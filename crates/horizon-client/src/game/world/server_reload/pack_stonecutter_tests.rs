//! Single player's window never loads the world's packs; its server does. The window lists its
//! station menus by the server's tables, so a pack's stonecutting recipe shows, and each button is
//! the one the server takes the owner's click by (`stonecutter_table`).
use super::*;

#[test]
#[ignore = "daily"]
fn the_window_lists_the_stonecutting_recipes_of_its_worlds_packs() {
    let _publication = horizon_client::datapack_net::isolate_server_publication();
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let pack = root.join("datapacks/cut");
    write(
        &pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"fixture","min_format":94,"max_format":94}}"#,
    );
    write(
        &pack.join("data/fixture/recipe/aa_stone_to_diamond.json"),
        r#"{"type":"minecraft:stonecutting","ingredient":"minecraft:stone","result":{"id":"minecraft:diamond","count":3}}"#,
    );
    write(
        &root.join("datapacks.json"),
        r#"{"enabled":["vanilla","file/cut"],"disabled":[]}"#,
    );
    with_game(|game| {
        let window = crate::game::integrated::serve_in_place(game);
        game.load_world(request(root)).unwrap();
        let stone = horizon_client::items::ItemStack::new("minecraft:stone", 1);
        let ids = |game: &Game<'_>| -> Vec<String> {
            let env = game.menu_env();
            env.station_recipes
                .stonecutter(env.loop_context, &stone)
                .iter()
                .map(|r| r.id.clone())
                .collect()
        };
        let server = ids(game);
        assert!(server.iter().any(|id| id == "fixture:aa_stone_to_diamond"), "{server:?}");
        // The window: the same game without the world's tables, joined to the
        // server that published them.
        game.world_tables = None;
        game.integrated = Some(window);
        game.refresh_server_stonecutting();
        assert_eq!(ids(game), server);
    });
}
