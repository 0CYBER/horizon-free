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
    use horizon_client::menu::Input;
    use horizon_protocol::packets::{
        configuration::{RegistryTags, TagEntry, UpdateTags},
        play::{self, Clientbound as C},
    };

    // Even a listener which leaves the offer alone caches the result.
    struct Listener;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Listener {
        fn anvil_update(
            &self,
            _: mod_api::HostSide<'_>,
            _: &mut mod_api::AnvilUpdateEvent<'_>,
        ) -> mod_api::Flow {
            mod_api::Flow::Continue
        }
    }
    let check = |game: &mut Game<'_>| {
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
        // The sword already has an offer when the tags change.
        let mut book = ItemStack::new("minecraft:enchanted_book", 1);
        book.set_crafting_enchantments(vec![("minecraft:sharpness".into(), 1)]);
        let mut station = Station::new(Kind::Anvil, [0, 64, 0]);
        station.inputs[0] = Some(ItemStack::new("minecraft:diamond_sword", 1));
        station.inputs[1] = Some(book.clone());
        game.station = Some(station);
        game.station_after_input();
        assert!(game.station.as_ref().unwrap().result.is_some());
        let sharp_weapons = |ids| {
            C::UpdateTags(UpdateTags {
                registries: vec![RegistryTags {
                    registry: "minecraft:item".into(),
                    tags: vec![TagEntry {
                        name: "minecraft:enchantable/sharp_weapon".into(),
                        ids,
                    }],
                }],
            })
        };
        game.handle_packet(sharp_weapons(vec![stick])).unwrap();
        // `ClientPacketListener.handleUpdateTags` leaves the existing offer
        // alone. Moving an unrelated stack must not invalidate it either.
        assert!(game.station.as_ref().unwrap().result.is_some());
        *game.slot_mut(9) = Some(ItemStack::new("minecraft:stone", 1));
        assert!(game.click_open_inventory(Some(9), 0, Input::Pickup));
        assert!(game.click_open_inventory(Some(10), 0, Input::Pickup));
        let station = game.station.as_ref().unwrap();
        assert_eq!(station.anvil.cost, 1);
        assert!(station.result.is_some());

        // `Slot.setByPlayer` runs even for equal-valued stacks: an
        // identical book must not restore the hook's pre-reload result.
        *game.slot_mut(0) = Some(book);
        assert!(game.click_open_inventory(Some(super::super::INPUT + 1), 0, Input::Swap));
        assert!(game.station.as_ref().unwrap().result.is_none());

        // Removing and reinserting the book still uses the new tags.
        for _ in 0..2 {
            assert!(game.click_open_inventory(Some(super::super::INPUT + 1), 0, Input::Pickup));
        }
        let station = game.station.as_ref().unwrap();
        assert!(station.inputs[1].is_some());
        assert!(station.result.is_none());

        let preview = |game: &mut Game<'_>, item: &str| {
            let mut book = ItemStack::new("minecraft:enchanted_book", 1);
            book.set_crafting_enchantments(vec![("minecraft:sharpness".into(), 1)]);
            let mut station = Station::new(Kind::Anvil, [0, 64, 0]);
            station.inputs[0] = Some(ItemStack::new(item, 1));
            station.inputs[1] = Some(book);
            game.station = Some(station);
            game.station_after_input();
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

        // AnvilMenu.setItemName only recreates the result on a real edit.
        // Moving the caret leaves the stick's offer valid until then.
        game.handle_packet(sharp_weapons(vec![])).unwrap();
        assert!(game.station_key(winit::keyboard::KeyCode::ArrowLeft));
        assert!(game.station.as_ref().unwrap().result.is_some());
        game.station_text(Some("!"), false);
        assert!(game.station.as_ref().unwrap().result.is_none());
        let _ = game.integrated.take();
        let _ = game.remote.take();
    };
    let mods = vec![mod_api::ModEntry::new("listener", Box::new(Listener))].into();
    mod_platform::testing::with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_client_game(check);
    });
}

/// A predicted swap resets the box before the server replies. Typing the
/// last name sent still changes the new item's preview.
#[test]
#[ignore = "daily"]
fn a_previously_sent_name_renames_the_new_anvil_input() {
    use horizon_client::menu::Input;
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        let (pipe, _server) = Pipe::pair();
        game.connect_local(pipe, "RenameTest").unwrap();
        let mut station = Station::new(Kind::Anvil, [0; 3]);
        station.inputs[0] = Some(ItemStack::new("minecraft:diamond_sword", 1));
        game.station = Some(station);
        game.station_after_input();
        let rename = |game: &mut Game<'_>| {
            game.station.as_mut().unwrap().rename.set_value("A");
            game.station_text(None, false);
            let result = game.station.as_ref().unwrap().result.as_ref().unwrap();
            assert_eq!(result.custom_name().as_deref(), Some("A"));
        };
        rename(game);

        let mut next = ItemStack::new("minecraft:iron_sword", 1);
        next.data_mut().custom_name = Some(horizon_core::nbt::Tag::String("B".into()));
        *game.slot_mut(0) = Some(next);
        assert!(game.click_open_inventory(Some(super::super::INPUT), 0, Input::Swap));
        assert_eq!(game.station.as_ref().unwrap().rename.value, "B");
        rename(game);
        assert_eq!(
            &*game.station.as_ref().unwrap().result.as_ref().unwrap().item,
            "minecraft:iron_sword"
        );
    });
}
