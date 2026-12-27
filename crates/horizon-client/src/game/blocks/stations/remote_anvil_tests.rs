use super::super::super::{Game, execution_role::ExecutionRole, game_tests::tests::server_game};
use super::super::{Kind, Station};
use horizon_client::items::ItemStack;
use horizon_protocol::connection::Pipe;
use std::sync::Arc;

/// A client on a server whose data pack adds `fixture:drill`, which the
/// game's own table doesn't have: the registry sync sent its definition.
fn client_on_a_server_with_a_custom_enchantment<'a>(
    resources: &'a mut Option<Arc<super::super::super::Resources>>,
) -> Game<'a> {
    let mut game = server_game(resources);
    game.options.execution_role = ExecutionRole::Client;
    let (client, _server) = Pipe::pair();
    game.connect_local(client, "AnvilTest").unwrap();
    let definition = serde_json::json!({
        "description": "Drill", "supported_items": "minecraft:diamond_pickaxe",
        "weight": 1, "max_level": 3, "min_cost": {"base": 1, "per_level_above_first": 0},
        "max_cost": {"base": 1, "per_level_above_first": 0}, "anvil_cost": 1,
        "slots": ["mainhand"], "effects": {}
    });
    let synced = game
        .stations()
        .enchantments
        .with_entries([("fixture:drill", &definition)])
        .expect("fixture:drill is a valid enchantment")
        .expect("the game's own table lacks fixture:drill");
    game.remote.as_mut().unwrap().enchantments = Some(Arc::new(synced));
    game
}

/// `AnvilMenu.createResult` on the client reads the synced registry, so a
/// book of a data pack's enchantment on a pickaxe shows its result, as the
/// server computes it, instead of the red cross (#8688).
#[test]
#[ignore = "daily"]
fn a_servers_custom_enchantment_book_gives_an_anvil_result() {
    let mut resources = None;
    let mut game = client_on_a_server_with_a_custom_enchantment(&mut resources);
    let mut book = ItemStack::new("minecraft:enchanted_book", 1);
    book.set_crafting_enchantments(vec![("fixture:drill".into(), 2)]);
    let mut station = Station::new(Kind::Anvil, [0, 64, 0]);
    station.inputs[0] = Some(ItemStack::new("minecraft:diamond_pickaxe", 1));
    station.inputs[1] = Some(book);
    game.station = Some(station);

    game.station_changed();

    let station = game.station.as_ref().unwrap();
    let result = station.result.as_ref().expect("an anvil result");
    assert_eq!(&*result.item, "minecraft:diamond_pickaxe");
    assert_eq!(
        result.enchantments(),
        &[(Arc::<str>::from("fixture:drill"), 2)]
    );
    assert!(station.anvil.cost > 0);
}

/// The integrated owner's anvil preview follows the item tags its server
/// sent: after a data pack moves `#minecraft:enchantable/sharp_weapon` to
/// the stick (the `/reload` case, #25930), a sharpness book previews on a
/// stick and no longer on a diamond sword, matching what the server allows
/// instead of the prepared table's ghost result.
#[test]
#[ignore = "daily"]
fn integrated_owner_anvil_preview_reads_the_received_item_tags() {
    use horizon_protocol::packets::{
        configuration::{RegistryTags, TagEntry, UpdateTags},
        play::{self, Clientbound as C},
    };

    crate::game::native_entity_refs::tests::with_client_game(|game| {
        let (pipe, _server) = Pipe::pair();
        game.connect_local(pipe, "AnvilTagTest").unwrap();
        game.handle_packet(C::Login(play::Login {
            player_id: 7,
            hardcore: false,
            levels: vec!["minecraft:overworld".into()],
            max_players: 20,
            chunk_radius: 8,
            simulation_distance: 8,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: play::SpawnInfo {
                dimension_type: 0,
                dimension: "minecraft:overworld".into(),
                game_type: 0,
                previous_game_type: None,
                flat: false,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
            online_mode: false,
            enforces_secure_chat: false,
        }))
        .unwrap();
        // Model the owner window's attachment to its server, as the
        // enchantment-support tag test does; the real packet handler
        // installs the tags below.
        let window = crate::game::integrated::serve_in_place(game);
        game.serving = None;
        game.integrated = Some(window);
        let builtin = game.remote.as_ref().unwrap().builtin.clone();
        let stick = builtin
            .get("minecraft:item")
            .unwrap()
            .id("minecraft:stick")
            .unwrap();
        // An anvil left open across the tag update: the sword previews under
        // the prepared table, then the packet alone must refresh it away.
        let mut book = ItemStack::new("minecraft:enchanted_book", 1);
        book.set_crafting_enchantments(vec![("minecraft:sharpness".into(), 1)]);
        let mut station = Station::new(Kind::Anvil, [0, 64, 0]);
        station.inputs[0] = Some(ItemStack::new("minecraft:diamond_sword", 1));
        station.inputs[1] = Some(book);
        game.station = Some(station);
        game.station_changed();
        assert!(game.station.as_ref().unwrap().result.is_some());
        game.handle_packet(C::UpdateTags(UpdateTags {
            registries: vec![RegistryTags {
                registry: "minecraft:item".into(),
                tags: vec![TagEntry {
                    name: "minecraft:enchantable/sharp_weapon".into(),
                    ids: vec![stick],
                }],
            }],
        }))
        .unwrap();
        // No explicit station_changed: installing the tags refreshed it.
        assert!(game.station.as_ref().unwrap().result.is_none());

        let preview = |game: &mut Game<'_>, item: &str| {
            let mut book = ItemStack::new("minecraft:enchanted_book", 1);
            book.set_crafting_enchantments(vec![("minecraft:sharpness".into(), 1)]);
            let mut station = Station::new(Kind::Anvil, [0, 64, 0]);
            station.inputs[0] = Some(ItemStack::new(item, 1));
            station.inputs[1] = Some(book);
            game.station = Some(station);
            game.station_changed();
            game.station
                .as_ref()
                .unwrap()
                .result
                .as_ref()
                .map(|result| result.item.to_string())
        };
        assert_eq!(preview(game, "minecraft:diamond_sword"), None);
        assert_eq!(
            preview(game, "minecraft:stick").as_deref(),
            Some("minecraft:stick")
        );
        let _ = game.integrated.take();
        let _ = game.remote.take();
    });
}
