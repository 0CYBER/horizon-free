use super::View;
use crate::game::Game;
use horizon_client::advancements::{World, id_matches};
use serde_json::json;

/// `LocationPredicate.structures` names a `#tag`: the game's own
/// `worldgen/structure` tags, and with a world's data packs theirs over
/// the game's.
#[test]
#[ignore = "daily"]
fn location_structure_tags_hold_their_structures() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root.clone(),
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    let set = |s: &str| json!(s);
    let holds = |game: &Game, tag: &str, id: &str| {
        id_matches(&set(tag), "worldgen/structure", id, &View(game))
    };
    // A world without packs: the game's own tags.
    assert!(game.world_tables.is_none());
    assert!(holds(
        &game,
        "#minecraft:village",
        "minecraft:village_taiga"
    ));
    assert!(holds(&game, "#shipwreck", "minecraft:shipwreck_beached"));
    assert!(!holds(&game, "#minecraft:village", "minecraft:shipwreck"));
    assert!(!View(&game).in_tag("worldgen/structure", "mypack:village", "minecraft:igloo"));

    // A pack's own tag (nesting the game's) and an addition to the game's.
    let dir = std::env::temp_dir().join(format!("horizon-structure-tags-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let pack = dir.join("datapacks").join("mypack");
    let tags = pack.join("data/mypack/tags/worldgen/structure");
    let game_tags = pack.join("data/minecraft/tags/worldgen/structure");
    std::fs::create_dir_all(&tags).unwrap();
    std::fs::create_dir_all(&game_tags).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"fixture"}}"#,
    )
    .unwrap();
    std::fs::write(
        tags.join("village.json"),
        r##"{"values": ["#minecraft:village", "minecraft:igloo"]}"##,
    )
    .unwrap();
    std::fs::write(
        game_tags.join("shipwreck.json"),
        r#"{"values": ["minecraft:ocean_ruin_cold"]}"#,
    )
    .unwrap();
    let settings = json!({"enabled": ["file/mypack"], "disabled": []});
    std::fs::write(dir.join("datapacks.json"), settings.to_string()).unwrap();
    game.world_root = dir.clone();
    let stack = crate::game::functions::pack_stack(
        &dir,
        &root,
        &horizon_assets::resource_source::ResourceSource::directory(root.clone()),
        &Default::default(),
        false,
        &[],
        &[],
    );
    let (tables, _, _) = game.stage_world_tables(&stack, false, &root).unwrap();
    game.world_tables = tables;
    assert!(game.world_tables.is_some());
    assert!(holds(&game, "#mypack:village", "minecraft:igloo"));
    assert!(holds(&game, "#mypack:village", "minecraft:village_plains"));
    assert!(!holds(&game, "#mypack:village", "minecraft:shipwreck"));
    assert!(holds(
        &game,
        "#minecraft:shipwreck",
        "minecraft:ocean_ruin_cold"
    ));
    assert!(holds(&game, "#minecraft:shipwreck", "minecraft:shipwreck"));
    let _ = std::fs::remove_dir_all(&dir);
}
