#![cfg(test)]
use super::Game;
use super::native_menu_places::tests::{BOX_SIZE, backpack_menu, held_slot, with_base_game};
use super::native_menu_places::{
    diff_input_changes, place_matches_backing, unwrap_item_place_root,
};
use mod_api::__private::game::Fields;
use mod_api::{
    Hand, HostTransaction, ItemPlace, ItemResource, MenuSlotChange, MenuSlotPlace, MenuSlotStorage,
    MenuSlotWrite, ServerHost,
};

#[test]
fn result_place_preserves_storage_and_marks_take_only() {
    let held = MenuSlotPlace::HeldItem {
        hand: Hand::Main,
        slot: 2,
    };
    assert!(!held.is_result());
    let result = held.into_result();
    assert!(result.is_result());
    assert_eq!(
        result,
        MenuSlotPlace::Result(MenuSlotStorage::HeldItem {
            hand: Hand::Main,
            slot: 2,
        })
    );
    assert_eq!(result.storage(), held.storage());
    // Wrapping a result place again stays a single Result without nesting.
    assert_eq!(result.into_result(), result);
}

#[test]
fn entity_and_mod_place_writes_match_backed_slots() {
    let entity = mod_api::EntityRef::new(mod_api::WorldEpoch::new(1), 42);
    let other_entity = mod_api::EntityRef::new(mod_api::WorldEpoch::new(1), 99);
    let places = [
        MenuSlotPlace::EntityItems { entity, slot: 0 },
        MenuSlotPlace::EntityItems { entity, slot: 1 }.into_result(),
        MenuSlotPlace::ModItem {
            provider: "test:back",
            key: 7,
            slot: 0,
        },
    ];

    let entity_slot = ItemPlace::EntitySlot {
        entity: entity.id(),
        slot: 0,
    };
    let wrapped_entity_slot = ItemPlace::Strict(Box::new(ItemPlace::Nested {
        parent: Box::new(entity_slot.clone()),
        slot: 2,
    }));
    assert!(place_matches_backing(
        unwrap_item_place_root(&wrapped_entity_slot),
        &places
    ));
    assert!(place_matches_backing(
        &ItemPlace::Equipment {
            entity: entity.id(),
            slot: mod_api::EquipmentSlot::MainHand,
        },
        &places
    ));
    assert!(!place_matches_backing(
        &ItemPlace::EntitySlot {
            entity: other_entity.id(),
            slot: 0,
        },
        &places
    ));
    assert!(place_matches_backing(
        &ItemPlace::Mod {
            provider: "test:back",
            key: 7,
        },
        &places
    ));
    assert!(!place_matches_backing(
        &ItemPlace::Mod {
            provider: "test:back",
            key: 8,
        },
        &places
    ));
}

#[test]
fn diff_input_changes_skips_results_and_batches_in_ascending_order() {
    let keys = std::sync::Arc::new(std::sync::Mutex::new(None));
    struct KeyGrabber(
        std::sync::Arc<
            std::sync::Mutex<Option<(mod_api::ItemKey, mod_api::ItemKey, mod_api::ItemKey)>>,
        >,
    );
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for KeyGrabber {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            *self.0.lock().unwrap() = Some((
                r.item_key("minecraft:stone"),
                r.item_key("minecraft:diamond"),
                r.item_key("minecraft:iron_ingot"),
            ));
        }
    }
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "diff_fixture",
        Box::new(KeyGrabber(std::sync::Arc::clone(&keys))),
    )]
    .into();
    crate::game::api_values::install_parts(&mods).unwrap();
    let (stone_k, diamond_k, iron_k) = keys.lock().unwrap().unwrap();
    let stone = Some(mod_api::ItemStack::new(stone_k, 4).unwrap());
    let diamond = Some(mod_api::ItemStack::new(diamond_k, 2).unwrap());
    let iron = Some(mod_api::ItemStack::new(iron_k, 1).unwrap());
    let before = vec![None, stone.clone(), None, stone.clone()];
    let after = vec![
        diamond.clone(),
        stone.clone(),
        iron.clone(),
        diamond.clone(),
    ];
    // Slot 2 is a take-only result slot; slots 0 and 3 are changed inputs; slot 1 is unchanged.
    let take_only = [false, false, true, false];
    let changes = diff_input_changes(&before, &after, &take_only);
    assert_eq!(
        changes,
        vec![
            MenuSlotChange::new(0, None, diamond.clone()),
            MenuSlotChange::new(3, stone, diamond),
        ]
    );
}

struct SlotChangePart {
    stone: mod_api::ItemKey,
    iron: mod_api::ItemKey,
    diamond: mod_api::ItemKey,
}
#[mod_api::horizon_part]
impl mod_api::MenuPart for SlotChangePart {
    fn menu_slot_changed(
        &self,
        _: &dyn mod_api::Host,
        event: &mut mod_api::MenuSlotChangedEvent<'_>,
    ) {
        RECORDED_CHANGES.with(|log| log.borrow_mut().push(event.changes.to_vec()));
        if FORCE_BAD_WRITE.get() {
            event.writes.push(MenuSlotWrite::new(
                99,
                Some(mod_api::ItemStack::of(self.diamond)),
            ));
            return;
        }
        // Mirror slot 0's count of stone into result slot 2 as iron ingots.
        if let Some(stack) = event.context.slot(mod_api::MenuContainer::Main, 0)
            && stack.item() == self.stone
        {
            event.writes.push(MenuSlotWrite::new(
                2,
                Some(mod_api::ItemStack::new(self.iron, stack.count()).unwrap()),
            ));
        } else {
            event.writes.push(MenuSlotWrite::new(2, None));
        }
    }
}

std::thread_local! {
    static RECORDED_CHANGES: std::cell::RefCell<Vec<Vec<MenuSlotChange>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static FORCE_BAD_WRITE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct ProcessingMod;
#[mod_api::__subscriptions]
impl mod_api::Hooks for ProcessingMod {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let item = r.item_key("minecraft:shulker_box");
        r.item_container(&item, |_: &dyn mod_api::Host| Some(BOX_SIZE.get()));
        let stone = r.item_key("minecraft:stone");
        let iron = r.item_key("minecraft:iron_ingot");
        let diamond = r.item_key("minecraft:diamond");
        let _ = r.item_key("minecraft:filled_map");
        r.menu_part(
            "minecraft:generic_9x3",
            SlotChangePart {
                stone,
                iron,
                diamond,
            },
        );
    }
}

pub(super) fn with_processing_game(test: impl FnOnce(&mut Game<'_>)) {
    RECORDED_CHANGES.with(|log| log.borrow_mut().clear());
    FORCE_BAD_WRITE.set(false);
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "processing_fixture",
        Box::new(ProcessingMod),
    )]
    .into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || with_base_game(test));
}

#[test]
#[ignore = "daily"]
fn backed_result_slot_refuses_placement_allows_take_and_fires_batched_slot_changed() {
    with_processing_game(|game| {
        let window = backpack_menu(game);
        let stone_key = mod_api::__private::item_key("minecraft:stone").unwrap();
        let iron_key = mod_api::__private::item_key("minecraft:iron_ingot").unwrap();
        let host: &mut dyn ServerHost = game;
        let menu = host.menu(123, window).unwrap();
        let player = menu.fields().player;
        // Slots 0 and 1 are inputs; slot 2 is a take-only result slot.
        let places = vec![
            MenuSlotPlace::HeldItem {
                hand: Hand::Main,
                slot: 0,
            },
            MenuSlotPlace::HeldItem {
                hand: Hand::Main,
                slot: 1,
            },
            MenuSlotPlace::HeldItem {
                hand: Hand::Main,
                slot: 2,
            }
            .into_result(),
        ];
        assert_eq!(
            game.player_back_mod_menu_slots(player, window, places),
            Ok(())
        );
        let host: &mut dyn ServerHost = game;
        assert_eq!(
            menu.slot_holds(host, 2, &mod_api::ItemStack::of(stone_key)),
            Some(0),
            "take-only result slot reports 0 capacity"
        );

        // Pick up the 64 stone from inventory slot 9 (menu slot 27) onto the cursor, then
        // attempt to place into take-only result slot 2: must be refused unchanged.
        assert!(game.place_menu_click(123, window, 27, 0, 0));
        assert!(game.place_menu_click(123, window, 2, 0, 0));
        let host: &mut dyn ServerHost = game;
        assert_eq!(
            held_slot(2).amount(host),
            0,
            "result slot refused placement"
        );
        assert_eq!(menu.cursor().amount(host), 64, "cursor kept its stack");
        assert!(
            RECORDED_CHANGES.with(|log| log.borrow().is_empty()),
            "refused placement fired no slot-change notice"
        );

        // Place 1 stone into input slot 0 via right-click: fires menu_slot_changed and
        // populates result slot 2 with 1 iron ingot.
        assert!(game.place_menu_click(123, window, 0, 1, 0));
        let host: &mut dyn ServerHost = game;
        assert_eq!(held_slot(0).amount(host), 1);
        assert_eq!(
            held_slot(2).stack(host),
            Some(mod_api::ItemStack::new(iron_key, 1).unwrap())
        );
        assert_eq!(RECORDED_CHANGES.with(|log| log.borrow().len()), 1);

        // Put cursor back to inventory slot 9 (menu slot 27), then shift-click result slot 2
        // out into inventory: succeeds and does NOT fire menu_slot_changed.
        assert!(game.place_menu_click(123, window, 27, 0, 0));
        assert!(game.place_menu_click(123, window, 2, 0, 1));
        let host: &mut dyn ServerHost = game;
        assert_eq!(held_slot(2).amount(host), 0, "result slot was taken out");
        assert_eq!(
            RECORDED_CHANGES.with(|log| log.borrow().len()),
            1,
            "taking from a result slot never fires menu_slot_changed"
        );

        // Batched backing write to slots 1 then 0 inside one committed transaction fires one
        // menu_slot_changed call in ascending slot order (0, 1).
        RECORDED_CHANGES.with(|log| log.borrow_mut().clear());
        let host: &mut dyn ServerHost = game;
        let stone = ItemResource::of(&mod_api::ItemStack::of(stone_key));
        let _: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(
                ItemPlace::MenuSlot { menu, slot: 1 }.insert(host, tx, &stone, 3),
                3
            );
            assert_eq!(
                ItemPlace::MenuSlot { menu, slot: 0 }.insert(host, tx, &stone, 2),
                2
            );
            Ok(())
        });
        game.menu_places_changed(123, window);
        RECORDED_CHANGES.with(|log| {
            let log = log.borrow();
            assert_eq!(log.len(), 1, "one batched notice for the transaction");
            assert_eq!(log[0].len(), 2);
            assert_eq!(log[0][0].slot, 0);
            assert_eq!(log[0][1].slot, 1);
        });
        let host: &mut dyn ServerHost = game;
        assert_eq!(
            held_slot(2).stack(host),
            Some(mod_api::ItemStack::new(iron_key, 3).unwrap())
        );

        // Two commits cancelling one another still produce two batches before mirror sync.
        RECORDED_CHANGES.with(|log| log.borrow_mut().clear());
        let _: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(held_slot(1).extract(host, tx, &stone, 3), 3);
            Ok(())
        });
        let _: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(held_slot(1).insert(host, tx, &stone, 3), 3);
            Ok(())
        });
        assert_eq!(RECORDED_CHANGES.with(|log| log.borrow().len()), 2);

        // Aborted transaction fires no menu_slot_changed.
        RECORDED_CHANGES.with(|log| log.borrow_mut().clear());
        let host: &mut dyn ServerHost = game;
        let _: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(
                ItemPlace::MenuSlot { menu, slot: 1 }.insert(host, tx, &stone, 1),
                1
            );
            Err(())
        });
        game.menu_places_changed(123, window);
        assert!(RECORDED_CHANGES.with(|log| log.borrow().is_empty()));
    });
}

pub(super) fn rejecting_menu(game: &mut Game<'_>) -> i32 {
    let window = backpack_menu(game);
    let host: &mut dyn ServerHost = game;
    let menu = host.menu(123, window).unwrap();
    let player = menu.fields().player;
    let places = vec![
        MenuSlotPlace::HeldItem {
            hand: Hand::Main,
            slot: 0,
        },
        MenuSlotPlace::HeldItem {
            hand: Hand::Main,
            slot: 1,
        }
        .into_result(),
    ];
    assert_eq!(
        game.player_back_mod_menu_slots(player, window, places),
        Ok(())
    );
    // Force the listener to return an out-of-range MenuSlotWrite (slot 99).
    FORCE_BAD_WRITE.set(true);
    window
}

#[test]
#[ignore = "daily"]
fn menu_slot_changed_rolls_back_click_on_invalid_write() {
    with_processing_game(|game| {
        let window = rejecting_menu(game);
        use super::{api_values::TryIntoApi, maps::MapData};
        let source = game.new_map_id(MapData::fresh(0.0, 0.0, 0, "minecraft:overworld"));
        let mut map = horizon_client::items::ItemStack::new("minecraft:filled_map", 1);
        map.data_mut().map_id = Some(source);
        map.data_mut().map_post_processing = Some(1);
        let map = ItemResource::of(&map.try_into_api().unwrap());
        let host: &mut dyn ServerHost = game;
        let menu = host.menu(123, window).unwrap();
        let player = menu.fields().player;
        // Shift-click 64 stone from inventory slot 9 (menu slot 27) into input slot 0:
        // listener's bad write must roll back the entire click.
        assert!(game.place_menu_click(123, window, 27, 0, 1));
        let host: &mut dyn ServerHost = game;
        assert_eq!(
            held_slot(0).amount(host),
            0,
            "input slot rolled back on bad write"
        );
        assert_eq!(
            ItemPlace::PlayerSlot {
                player: 123,
                slot: 9,
            }
            .amount(host),
            64,
            "player inventory rolled back on bad write"
        );
        let stone = mod_api::__private::item_key("minecraft:stone").unwrap();
        let resource = ItemResource::of(&mod_api::ItemStack::of(stone));
        let _: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(held_slot(0).insert(host, tx, &resource, 1), 1);
            assert_eq!(menu.cursor().insert(host, tx, &map, 1), 1);
            assert_ne!(menu.cursor().resource(host).as_ref(), Some(&map));
            Ok(())
        });
        assert_eq!(
            held_slot(0).amount(host),
            0,
            "bad output undoes backing write"
        );
        assert!(menu.cursor().stack(host).is_none());
        assert_eq!(
            game.player_stat(player, mod_api::StatType::Crafted, "minecraft:filled_map"),
            Some(0)
        );
        assert_eq!(game.known_last_map_id(), source);
        assert!(game.with_map(source + 1, |_| ()).is_none());
        assert_eq!(
            game.new_map_id(MapData::fresh(0.0, 0.0, 2, "minecraft:overworld")),
            source + 1
        );
    });
}

#[test]
#[ignore = "daily"]
fn content_declared_result_slot_reports_zero_holds() {
    with_processing_game(|game| {
        let window = backpack_menu(game);
        // Declare slot 2 a result in the menu's content type, as a mod menu type does,
        // before backing plain (non-Result) places over it.
        let kind: &'static horizon_client::containers::ModMenuType =
            Box::leak(Box::new(horizon_client::containers::ModMenuType {
                id: "processing_fixture:menu",
                slots: 27,
                data_slots: 0,
                results: vec![2],
                inputs: Vec::new(),
                crafting: None,
                links: None,
                player_equipment: false,
            }));
        let guests = &mut game.lan.as_mut().unwrap().hub.guests;
        let index = guests.connection_index(1).unwrap();
        guests.update(index, |g| {
            g.menu.as_mut().unwrap().mod_type = Some(kind);
        });
        let host: &mut dyn ServerHost = game;
        let menu = host.menu(123, window).unwrap();
        let player = menu.fields().player;
        let places = vec![
            MenuSlotPlace::HeldItem {
                hand: Hand::Main,
                slot: 0,
            },
            MenuSlotPlace::HeldItem {
                hand: Hand::Main,
                slot: 1,
            },
            MenuSlotPlace::HeldItem {
                hand: Hand::Main,
                slot: 2,
            },
        ];
        assert_eq!(
            game.player_back_mod_menu_slots(player, window, places),
            Ok(())
        );
        let stone_key = mod_api::__private::item_key("minecraft:stone").unwrap();
        let host: &mut dyn ServerHost = game;
        assert_eq!(
            menu.slot_holds(host, 2, &mod_api::ItemStack::of(stone_key)),
            Some(0),
            "content-declared result slot reports 0 capacity"
        );
        assert_ne!(
            menu.slot_holds(host, 0, &mod_api::ItemStack::of(stone_key)),
            Some(0),
            "plain input slot still holds"
        );
    });
}
