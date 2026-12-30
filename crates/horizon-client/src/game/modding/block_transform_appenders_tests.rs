#![cfg(test)]
//! `neoforge:block_transform_appenders` from a world's data packs to a held tool, and over the wire.
use crate::game::{Game, Hit, native_entity_refs::tests::with_game};
use horizon_client::{chunk::Chunk, items::ItemStack};
use serde_json::{Value, json};
use std::sync::Arc;

fn copy(block: &str) -> Value {
    json!({"type": "minecraft:copy_properties", "source": {"id": block}})
}

fn match_block(block: &str, then: &str) -> Value {
    json!({
        "block_state_provider": {
            "type": "minecraft:rule_based",
            "rules": [{
                "if_true": {"type": "minecraft:matching_blocks", "blocks": block},
                "then": {"id": then}
            }]
        }
    })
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

fn write_pack(root: &std::path::Path, pack: &str, rel: &str, file: &Value) {
    let pack = root.join("datapacks").join(pack);
    let path = pack.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, file.to_string()).unwrap();
    let meta = r#"{"pack":{"description":"Appenders fixture"}}"#;
    std::fs::write(pack.join("pack.mcmeta"), meta).unwrap();
}

fn stage(game: &mut Game<'_>, reload: bool, resources: &std::path::Path) {
    // A world open builds the command registries before staging its tables
    // (`open_world_datapacks`); the data map load resolves the
    // `minecraft:block_transformer` registry against them, so without this
    // the appenders map is left out as a registry the game doesn't name.
    game.build_registries();
    let packs = game.reload_datapacks(false, &[]).unwrap();
    game.world_tables = game
        .stage_world_tables(&packs, reload, resources)
        .unwrap()
        .0;
}

#[test]
#[ignore = "daily"]
fn pack_appenders_follow_list_merge_order_and_reach_clients() {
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
        write_pack(
            root.path(),
            "base",
            "data/minecraft/tags/block/appendable.json",
            &json!({"values": ["minecraft:glass"]}),
        );
        write_pack(
            root.path(),
            "base",
            "data/minecraft/block_transformer/hoe.json",
            &json!([match_block("minecraft:bricks", "minecraft:gold_block")]),
        );
        write_pack(
            root.path(),
            "base",
            "data/neoforge/data_maps/block_transformer/block_transform_appenders.json",
            &json!({"values": {
                "minecraft:axe": [
                    {"sound": "minecraft:item.axe.strip"},
                    {
                        "block_state_provider": {
                            "type": "minecraft:rule_based",
                            "rules": [{
                                "if_true": {
                                    "type": "minecraft:matching_blocks",
                                    "blocks": "#minecraft:appendable"
                                },
                                "then": {"id": "minecraft:emerald_block"}
                            }]
                        },
                        "sound": "minecraft:block.anvil.use",
                        "loot": "minecraft:till/rooted_dirt",
                        "item_damage_per_use": 3
                    },
                    match_block("minecraft:cobblestone", "minecraft:stone")
                ],
                "minecraft:hoe": [],
                "minecraft:shovel": [match_block("minecraft:bricks", "minecraft:sand")],
                "minecraft:not_a_transformer": [match_block("minecraft:bricks", "minecraft:dirt")]
            }}),
        );
        write_pack(
            root.path(),
            "base",
            "data/neoforge/data_maps/block/transformables.json",
            &json!({"values": {
                "minecraft:bricks": {"transformers": {
                    "minecraft:hoe": {"block_state_provider": copy("minecraft:clay")},
                    "minecraft:shovel": {"block_state_provider": copy("minecraft:gravel")}
                }}
            }}),
        );
        write_pack(
            root.path(),
            "top",
            "data/neoforge/data_maps/block_transformer/block_transform_appenders.json",
            &json!({"values": {
                "minecraft:axe": [match_block("minecraft:cobblestone", "minecraft:dirt")],
                "minecraft:hoe": [match_block("minecraft:bricks", "minecraft:stone")]
            }}),
        );
        std::fs::write(
            root.path().join("datapacks.json"),
            r#"{"enabled":["file/base","file/top"],"disabled":[]}"#,
        )
        .unwrap();
        let resources = game.options.resources.clone();
        stage(game, false, &resources);

        let made = |used: Option<(String, String, Option<String>, u32)>| used.map(|used| used.0);
        // The snapshot and definitions a client receives, installed through
        // the production remote path at the end of this test.
        let (client_bytes, definitions) = {
            let tables = game.world_tables.as_ref().unwrap();
            (
                tables
                    .data_maps
                    .sync_snapshot()
                    .unwrap()
                    .unwrap()
                    .encode()
                    .unwrap(),
                tables.bound.files.clone(),
            )
        };
        assert_eq!(
            used(game, AXE, "minecraft:glass", UP),
            Some((
                "minecraft:emerald_block".into(),
                "minecraft:block.anvil.use".into(),
                Some("minecraft:till/rooted_dirt".into()),
                3
            )),
            "server: tag predicate"
        );
        assert_eq!(
            made(used(game, HOE, "minecraft:bricks", UP)).as_deref(),
            Some("minecraft:gold_block"),
            "server: own list beats appenders and transformables"
        );
        assert_eq!(
            made(used(game, SHOVEL, "minecraft:bricks", UP)).as_deref(),
            Some("minecraft:sand"),
            "server: appenders beat transformables"
        );
        assert_eq!(
            made(used(game, AXE, "minecraft:cobblestone", UP)).as_deref(),
            Some("minecraft:stone"),
            "server: earlier pack append wins"
        );

        write_pack(
            root.path(),
            "top",
            "data/neoforge/data_maps/block_transformer/block_transform_appenders.json",
            &json!({
                "values": {
                    "minecraft:axe": {
                        "value": [match_block("minecraft:cobblestone", "minecraft:dirt")],
                        "replace": true
                    }
                }
            }),
        );
        stage(game, true, &resources);
        assert_eq!(
            made(used(game, AXE, "minecraft:cobblestone", UP)).as_deref(),
            Some("minecraft:dirt"),
            "replace takes the earlier append"
        );

        write_pack(
            root.path(),
            "top",
            "data/neoforge/data_maps/block_transformer/block_transform_appenders.json",
            &json!({"remove": ["minecraft:axe"]}),
        );
        stage(game, true, &resources);
        assert_eq!(used(game, AXE, "minecraft:cobblestone", UP), None, "remove");

        write_pack(
            root.path(),
            "base",
            "data/neoforge/data_maps/block_transformer/block_transform_appenders.json",
            &json!({"values": {
                "minecraft:axe": {"entries": [match_block("minecraft:glass", "minecraft:stone")]},
                "minecraft:hoe": [],
                "minecraft:shovel": [match_block("minecraft:bricks", "minecraft:sand")]
            }}),
        );
        // No file-level `replace` here: that would clear the whole map,
        // shovel included, instead of testing the malformed axe value alone.
        write_pack(
            root.path(),
            "top",
            "data/neoforge/data_maps/block_transformer/block_transform_appenders.json",
            &json!({"values": {}}),
        );
        stage(game, true, &resources);
        assert_eq!(
            used(game, AXE, "minecraft:glass", UP),
            None,
            "non-list left out"
        );
        assert_eq!(
            made(used(game, HOE, "minecraft:bricks", UP)).as_deref(),
            Some("minecraft:gold_block"),
            "empty appenders leave the transformer's own list"
        );
        assert_eq!(
            made(used(game, SHOVEL, "minecraft:bricks", UP)).as_deref(),
            Some("minecraft:sand"),
            "sibling transformer still loads"
        );

        // A higher pack's non-list value cannot append, so the earlier
        // pack's list for that transformer stays.
        write_pack(
            root.path(),
            "base",
            "data/neoforge/data_maps/block_transformer/block_transform_appenders.json",
            &json!({"values": {
                "minecraft:axe": [match_block("minecraft:glass", "minecraft:stone")],
                "minecraft:shovel": [match_block("minecraft:bricks", "minecraft:sand")]
            }}),
        );
        write_pack(
            root.path(),
            "top",
            "data/neoforge/data_maps/block_transformer/block_transform_appenders.json",
            &json!({"values": {
                "minecraft:axe": {"entries": [match_block("minecraft:glass", "minecraft:dirt")]}
            }}),
        );
        stage(game, true, &resources);
        assert_eq!(
            made(used(game, AXE, "minecraft:glass", UP)).as_deref(),
            Some("minecraft:stone"),
            "higher non-list keeps the earlier list"
        );
        assert_eq!(
            made(used(game, SHOVEL, "minecraft:bricks", UP)).as_deref(),
            Some("minecraft:sand"),
            "sibling transformer still loads"
        );

        // An entry the network NBT encoder cannot send (a retained string
        // past the wire limit) is left out alone; the staged load and its
        // sibling entry still publish.
        let mut unencodable = match_block("minecraft:glass", "minecraft:stone");
        unencodable["extra"] = json!("x".repeat(65_536));
        write_pack(
            root.path(),
            "base",
            "data/neoforge/data_maps/block_transformer/block_transform_appenders.json",
            &json!({"values": {
                "minecraft:axe": [
                    unencodable,
                    match_block("minecraft:glass", "minecraft:emerald_block")
                ],
                "minecraft:shovel": [match_block("minecraft:bricks", "minecraft:sand")]
            }}),
        );
        write_pack(
            root.path(),
            "top",
            "data/neoforge/data_maps/block_transformer/block_transform_appenders.json",
            &json!({"values": {}}),
        );
        stage(game, true, &resources);
        assert_eq!(
            made(used(game, AXE, "minecraft:glass", UP)).as_deref(),
            Some("minecraft:emerald_block"),
            "unencodable entry left out, sibling loads"
        );
        assert_eq!(
            made(used(game, SHOVEL, "minecraft:bricks", UP)).as_deref(),
            Some("minecraft:sand"),
            "sibling transformer still loads"
        );

        write_pack(
            root.path(),
            "base",
            "data/neoforge/data_maps/block_transformer/block_transform_appenders.json",
            &json!({"replace": true, "values": {}}),
        );
        stage(game, true, &resources);
        assert_eq!(used(game, AXE, "minecraft:glass", UP), None);
        assert_eq!(
            made(used(game, SHOVEL, "minecraft:bricks", UP)).as_deref(),
            Some("minecraft:gravel"),
            "reload drops appenders and leaves transformables"
        );

        // The client side, through the production remote installation path:
        // a remote session holding the definitions the server sent, the
        // snapshot installed by `install_remote_data_maps`, and prediction
        // reading the remote store through `Game::block_transform_appenders`.
        let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(pipe, "AppendersClient").unwrap();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.remote.as_mut().unwrap().definitions = Some(definitions);
        game.install_remote_data_maps(&client_bytes).unwrap();
        assert_eq!(
            used(game, AXE, "minecraft:glass", UP),
            Some((
                "minecraft:emerald_block".into(),
                "minecraft:block.anvil.use".into(),
                Some("minecraft:till/rooted_dirt".into()),
                3
            )),
            "client: tag predicate"
        );
        assert_eq!(
            made(used(game, SHOVEL, "minecraft:bricks", UP)).as_deref(),
            Some("minecraft:sand"),
            "client: appenders beat transformables"
        );
        assert_eq!(
            made(used(game, AXE, "minecraft:cobblestone", UP)).as_deref(),
            Some("minecraft:stone"),
            "client: earlier pack append wins"
        );
    });
}
