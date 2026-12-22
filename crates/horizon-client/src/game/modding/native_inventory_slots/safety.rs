//! What a provider or a swap must not leave behind.
use super::*;

#[test]
#[ignore = "daily"]
fn zero_insert_report_rolls_back_writes_made_elsewhere() {
    with_inv_mod(|game| {
        LEAK_OPEN.set(true);
        open_to_lan(game);
        let mut p = guest(1);
        p.sender.menu_extra_rev = 2;
        p.carried = Some(ItemStack::new("minecraft:stone", 5));
        game.lan.as_mut().unwrap().hub.guests.push(p);
        game.sync_guest_inventory_extra_slots(1, true);
        let pickup = menu_extra_inventory::encode_pickup(&menu_extra_inventory::Pickup {
            generation: 0,
            id: "inv_slot_fixture:leak".into(),
            right: false,
        })
        .unwrap();
        // The view is empty, then holds the carried item: each takes its own insert.
        for view in [None, Some(ItemStack::new("minecraft:stone", 1))] {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.inventory[23] = view.clone());
            game.lan_guest_packet(
                1,
                S::CustomPayload(CustomPayload {
                    channel: menu_extra::CHANNEL.into(),
                    data: pickup.clone(),
                }),
            );
            let g = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
            assert_eq!(g.inventory[22], None, "view {view:?}");
            assert_eq!(g.carried.as_ref().map(|s| s.count), Some(5));
        }
    });
}

#[test]
#[ignore = "daily"]
fn swapping_a_look_alike_container_closes_another_players_backed_menu() {
    with_inv_mod(|game| {
        OWN_OPEN.set(true);
        open_to_lan(game);
        game.world
            .block_entities
            .insert((0, 64, 0), BlockEntity::Chest(vec![None; 27]));
        let mut first = ItemStack::new("minecraft:shulker_box", 1);
        first.data_mut().container = vec![(0, ItemStack::new("minecraft:dirt", 1))];
        first.tidy();
        let mut second = ItemStack::new("minecraft:shulker_box", 1);
        second.data_mut().container = vec![(0, ItemStack::new("minecraft:stone", 1))];
        second.tidy();
        if let Some(BlockEntity::Chest(slots)) = game.world.block_entities.get_mut(&(0, 64, 0)) {
            slots[0] = Some(first.clone());
        }
        let mut p = guest(1);
        p.sender.menu_extra_rev = 2;
        p.carried = Some(second.clone());
        let viewer = guest(2);
        let viewer_uuid = viewer.uuid;
        game.lan.as_mut().unwrap().hub.guests.push(p);
        game.lan.as_mut().unwrap().hub.guests.push(viewer);
        game.sync_guest_inventory_extra_slots(1, true);

        // The second player's menu shows the first player's mod place.
        let host: &mut dyn ServerHost = game;
        let player = host.player(viewer_uuid).unwrap();
        let window = host
            .open_menu(
                viewer_uuid,
                3,
                mod_api::Text::literal("Pack"),
                Vec::new(),
                mod_api::MenuReplace::CloseFirst,
            )
            .unwrap()
            .unwrap();
        let places = (0..27)
            .map(|slot| MenuSlotPlace::ModItem {
                provider: OWN_PROVIDER,
                key: 123,
                slot,
            })
            .collect();
        game.player_back_mod_menu_slots(player, window, places)
            .unwrap();
        assert!(game.menu(viewer_uuid, window).is_some());

        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: menu_extra_inventory::encode_pickup(&menu_extra_inventory::Pickup {
                    generation: 0,
                    id: "inv_slot_fixture:own".into(),
                    right: false,
                })
                .unwrap(),
            }),
        );
        let g = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!(g.carried.as_ref(), Some(&first), "the swap happened");
        assert!(game.menu(viewer_uuid, window).is_none());
    });
}
