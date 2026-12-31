/// `AnvilUpdateEvent`: not asked without a left input, and once per
/// `createResult`; a mod's output takes its cost and uses its material
/// cost of the right input when taken; a cancel leaves no result at
/// cost 0.
#[test]
fn an_anvil_update_sets_the_result_cost_and_material_or_cancels() {
    bare_env(|env| {
        let mut menu = Menu::new(Kind::Anvil);
        menu.set_slot(env, 1, stack("diamond", 5));
        assert!(menu.anvil_created());
        assert_eq!(menu.anvil_update(), None);
        menu.set_slot(env, 0, stack("iron_sword", 1));
        assert!(menu.anvil_created());
        assert!(!menu.anvil_created());
        let mut update = menu.anvil_update().unwrap();
        assert_eq!((&update.vanilla.output, &update.output), (&None, &None));
        update.output = stack("netherite_sword", 1);
        update.xp_cost = 7;
        update.material_cost = 2;
        menu.anvil_updated(update.clone(), false);
        assert_eq!(
            (menu.slot(2), menu.data[0]),
            (stack("netherite_sword", 1).as_ref(), 7)
        );
        menu.levels = 30;
        menu.click(env, 2, 0, Input::Pickup).unwrap();
        assert_eq!(menu.carried, stack("netherite_sword", 1));
        assert_eq!(
            (menu.slot(0), menu.slot(1)),
            (None, stack("diamond", 3).as_ref())
        );

        let mut menu = Menu::new(Kind::Anvil);
        menu.set_slot(env, 0, stack("iron_sword", 1));
        menu.set_slot(env, 1, stack("diamond", 5));
        menu.anvil_updated(update, true);
        assert_eq!((menu.slot(2), menu.data[0]), (None, 0));
    });
}

#[test]
fn an_anvil_update_preserves_signed_xp_cost_without_allowing_a_refund() {
    bare_env(|env| {
        for creative in [false, true] {
            for cost in [i32::MIN, -7, 0] {
                let mut menu = Menu::new(Kind::Anvil);
                menu.creative = creative;
                menu.levels = 30;
                menu.set_slot(env, 0, stack("iron_sword", 1));
                menu.set_slot(env, 1, stack("diamond", 5));
                let mut update = menu.anvil_update().unwrap();
                update.output = stack("netherite_sword", 1);
                update.xp_cost = cost;
                update.material_cost = -2;
                menu.anvil_updated(update.clone(), false);
                assert_eq!(menu.data[0], cost);
                assert_eq!(menu.anvil.repair_count, 0);
                assert_eq!(menu.slot(2), stack("netherite_sword", 1).as_ref());
                menu.click(env, 2, 0, Input::Pickup).unwrap();
                assert_eq!(menu.carried, None);
                assert_eq!(menu.slot(2), stack("netherite_sword", 1).as_ref());
                assert_eq!(menu.slot(0), stack("iron_sword", 1).as_ref());
                assert_eq!(menu.slot(1), stack("diamond", 5).as_ref());
                assert_eq!(menu.level_change, 0);
                menu.anvil_updated(update, true);
                assert_eq!((menu.slot(2), menu.data[0]), (None, 0));
            }
        }
    });
}

/// `AnvilUpdateEvent` on a rename with no right input: asked with the
/// text and vanilla's renamed result, which the output and cost start
/// at; a mod that only changes the cost keeps vanilla's result, and a
/// cancel leaves none.
#[test]
fn an_anvil_rename_alone_starts_at_vanillas_result() {
    bare_env(|env| {
        let renamed = || {
            let mut menu = Menu::new(Kind::Anvil);
            menu.set_slot(env, 0, stack("iron_sword", 1));
            menu.anvil_created();
            assert!(menu.rename(env, "Edge"));
            menu
        };
        let mut menu = renamed();
        let vanilla = (menu.slot(2).cloned(), menu.data[0]);
        assert!(vanilla.0.is_some());
        let mut update = menu.anvil_update().unwrap();
        assert_eq!(
            (update.right.as_ref(), update.name.as_deref()),
            (None, Some("Edge"))
        );
        assert_eq!(
            (&update.vanilla.output, &update.output),
            (&vanilla.0, &vanilla.0)
        );
        assert_eq!(
            (update.vanilla.xp_cost, update.xp_cost),
            (vanilla.1, vanilla.1)
        );
        update.xp_cost = 5;
        menu.anvil_updated(update.clone(), false);
        assert_eq!((menu.slot(2).cloned(), menu.data[0]), (vanilla.0, 5));

        let mut menu = renamed();
        let mut empty = update.clone();
        empty.output = None;
        menu.anvil_updated(empty, false);
        assert_eq!((menu.slot(2), menu.data[0]), (None, 5));

        let mut menu = renamed();
        menu.anvil_updated(update, true);
        assert_eq!((menu.slot(2), menu.data[0]), (None, 0));
    });
}

/// A rename beside a right input the anvil can't use changes neither
/// the (empty) result nor the cost, but `createResult` ran: the mods
/// are asked, and their output is the result.
#[test]
fn an_anvil_rename_that_changes_no_result_is_asked() {
    bare_env(|env| {
        let mut menu = Menu::new(Kind::Anvil);
        menu.set_slot(env, 0, stack("iron_sword", 1));
        menu.set_slot(env, 1, stack("dirt", 1));
        menu.anvil_created();
        let before = (menu.slot(2).cloned(), menu.data[0]);
        assert!(menu.rename(env, "Edge"));
        assert_eq!((menu.slot(2).cloned(), menu.data[0]), before);
        assert!(menu.anvil_created(), "createResult ran");
        let mut update = menu.anvil_update().unwrap();
        assert_eq!(update.name.as_deref(), Some("Edge"));
        update.output = stack("golden_sword", 1);
        menu.anvil_updated(update, false);
        assert_eq!(menu.slot(2), stack("golden_sword", 1).as_ref());
    });
}

/// `GrindstoneEvent`: a placed output with its experience is what the
/// take reports; the take's answer sets the inputs and the experience,
/// and a cancelled take keeps the inputs and gives nothing.
#[test]
fn grindstone_events_set_the_result_the_inputs_and_the_experience() {
    bare_env(|env| {
        let grindstone = || {
            let mut menu = Menu::new(Kind::Grindstone);
            menu.grind_hook = true;
            menu.set_slot(env, 0, stack("iron_sword", 1));
            menu.set_slot(env, 1, stack("iron_sword", 1));
            let mut place = menu.grindstone_place();
            place.output = stack("stick", 1);
            place.xp = 5;
            menu.grindstone_placed(place, false);
            menu.click(env, 2, 0, Input::Pickup).unwrap();
            menu
        };
        let mut menu = grindstone();
        assert_eq!(menu.carried, stack("stick", 1));
        let mut take = menu.grind_take.take().unwrap();
        assert_eq!(
            (&take.top, &take.bottom, take.xp),
            (&stack("iron_sword", 1), &stack("iron_sword", 1), 5)
        );
        // The inputs wait for the mods.
        assert_eq!(menu.slot(0), stack("iron_sword", 1).as_ref());
        take.new_top = stack("dirt", 1);
        assert_eq!(menu.grindstone_taken(env, take.clone(), false), Some(5));
        assert_eq!(
            (menu.slot(0), menu.slot(1)),
            (stack("dirt", 1).as_ref(), None)
        );

        let mut menu = grindstone();
        let take = menu.grind_take.take().unwrap();
        assert_eq!(menu.grindstone_taken(env, take, true), None);
        assert_eq!(menu.slot(1), stack("iron_sword", 1).as_ref());
        assert_eq!(menu.ground, None);

        let mut menu = Menu::new(Kind::Grindstone);
        menu.set_slot(env, 0, stack("iron_sword", 1));
        menu.load_slot(2, stack("golden_sword", 1));
        let mut place = menu.grindstone_place();
        assert_eq!(place.vanilla_output, stack("golden_sword", 1));
        assert_eq!(place.output, None);
        place.vanilla_output = stack("dirt", 1);
        menu.grindstone_placed(place, false);
        assert_eq!(menu.slot(2), stack("golden_sword", 1).as_ref());

        let mut place = menu.grindstone_place();
        place.vanilla_output = stack("golden_sword", 1);
        place.output = stack("stick", 1);
        menu.grindstone_placed(place, false);
        assert_eq!(menu.slot(2), stack("stick", 1).as_ref());

        let mut place = menu.grindstone_place();
        place.vanilla_output = None;
        menu.grindstone_placed(place, false);
        assert_eq!(menu.slot(2), stack("stick", 1).as_ref());

        // Cancellation wins even when a mod supplies an override.
        let mut place = menu.grindstone_place();
        place.output = stack("stick", 1);
        menu.grindstone_placed(place, true);
        assert_eq!(menu.slot(2), None);
    });
}

#[test]
fn quick_move_landing_never_fills_a_result() {
    with_bare_menu(Kind::Furnace("smelting"), |env, menu| {
        menu.creative = false;
        menu.set_slot(env, 2, stack("iron_ingot", 5));
        menu.set_slot(env, 30, stack("iron_ingot", 5));
        // An ingot with room in the output still goes elsewhere.
        assert_eq!(menu.quick_move_landing(env, 30), [3]);
        assert_eq!(menu.slot(2).map(|s| s.count), Some(5));
    });
    with_bare_menu(Kind::Furnace("smelting"), |env, menu| {
        menu.creative = false;
        // The whole output moves: into the partial stack, then an empty slot.
        menu.set_slot(env, 2, stack("iron_ingot", 5));
        menu.set_slot(env, 20, stack("iron_ingot", 62));
        assert_eq!(menu.quick_move_landing(env, 2), [20, 38]);
    });
    with_bare_menu(Kind::Furnace("smelting"), |env, menu| {
        menu.creative = false;
        // A full inventory: the output stays, nothing to land on.
        menu.set_slot(env, 2, stack("iron_ingot", 5));
        for i in 3..39 {
            menu.set_slot(env, i, stack("stone", 64));
        }
        assert!(menu.quick_move_landing(env, 2).is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn quick_move_landing_routes_a_crafting_table_like_vanilla() {
    with_menu(Kind::Crafting, |env, menu| {
        menu.creative = false;
        // 0 result, 1..10 grid, 10..37 inventory, 37..46 hotbar.
        menu.set_slot(env, 37, stack("oak_log", 2));
        assert_eq!(menu.quick_move_landing(env, 37), [1]);
    });
    with_menu(Kind::Crafting, |env, menu| {
        menu.creative = false;
        menu.set_slot(env, 1, stack("oak_log", 1));
        menu.settle(env);
        assert_eq!(menu.slot(0).map(|s| s.count), Some(4));
        assert_eq!(menu.quick_move_landing(env, 0), [45]);
    });
}

/// A smithing result taken is recorded for `ItemSmithedEvent` while a mod
/// listens: the inputs before the take used them and the stack taken.
/// A shift-click records it too (`onQuickCraft`).
#[test]
#[ignore = "daily"]
fn taking_a_smithing_result_records_its_inputs() {
    for input in [Input::Pickup, Input::QuickMove] {
        with_menu(Kind::Smithing, |env, menu| {
            menu.creative = false;
            menu.item_smithed_hook = true;
            let inputs = [
                stack("netherite_upgrade_smithing_template", 1),
                stack("diamond_sword", 1),
                stack("netherite_ingot", 2),
            ];
            for (i, input) in inputs.iter().enumerate() {
                menu.set_slot(env, i, input.clone());
            }
            menu.settle(env);
            menu.click(env, 3, 0, input).unwrap();
            assert_eq!(
                menu.item_smithed,
                vec![(inputs, stack("netherite_sword", 1).unwrap())],
                "{input:?}"
            );
            // One ingot is left, and nothing more is recorded.
            assert_eq!(menu.slot(2).map(|s| s.count), Some(1));
        });
    }
    // With no mod listening nothing is kept.
    with_menu(Kind::Smithing, |env, menu| {
        menu.creative = false;
        menu.set_slot(env, 0, stack("netherite_upgrade_smithing_template", 1));
        menu.set_slot(env, 1, stack("diamond_sword", 1));
        menu.set_slot(env, 2, stack("netherite_ingot", 1));
        menu.settle(env);
        menu.click(env, 3, 0, Input::Pickup).unwrap();
        assert!(menu.item_smithed.is_empty());
        assert!(menu.carried.is_some());
    });
}

/// A crafting grid's result taken is recorded for `native_item_crafted`:
/// the recipe the grid matched and the stack the player took.
#[test]
#[ignore = "daily"]
fn taking_a_crafting_result_records_the_crafted_stack() {
    with_menu(Kind::Crafting, |env, menu| {
        menu.creative = false;
        menu.set_slot(env, 1, stack("oak_log", 1));
        menu.settle(env);
        menu.click(env, 0, 0, Input::Pickup).unwrap();
        let mut grid = vec![None; 9];
        grid[0] = stack("oak_log", 1);
        assert_eq!(
            menu.item_crafted,
            vec![(
                "minecraft:oak_planks".to_owned(),
                stack("oak_planks", 4).unwrap(),
                grid
            )]
        );
    });
}

/// The inventory's own 2x2 grid is recorded as its 4 cells, the log in
/// the cell it was in.
#[test]
#[ignore = "daily"]
fn an_inventory_craft_records_its_four_grid_cells() {
    with_menu(Kind::Inventory, |env, menu| {
        menu.creative = false;
        menu.set_slot(env, 2, stack("oak_log", 1));
        menu.settle(env);
        menu.click(env, 0, 0, Input::Pickup).unwrap();
        assert_eq!(
            menu.item_crafted,
            vec![(
                "minecraft:oak_planks".to_owned(),
                stack("oak_planks", 4).unwrap(),
                vec![None, stack("oak_log", 1), None, None]
            )]
        );
    });
}

/// A shift-click that crafts three times records three takes, each with
/// the grid as it was before that craft.
#[test]
#[ignore = "daily"]
fn a_shift_click_craft_records_each_batch_with_its_grid() {
    with_menu(Kind::Crafting, |env, menu| {
        menu.creative = false;
        menu.set_slot(env, 1, stack("oak_log", 3));
        menu.settle(env);
        menu.click(env, 0, 0, Input::QuickMove).unwrap();
        let logs: Vec<_> = menu
            .item_crafted
            .iter()
            .map(|(_, _, grid)| (grid.len(), grid[0].as_ref().map(|s| s.count)))
            .collect();
        assert_eq!(logs, [(9, Some(3)), (9, Some(2)), (9, Some(1))]);
    });
}

/// `StonecutterMenu`'s `lastSoundTime`: a shift-click crafting a whole
/// stack plays the take sound once, not once per item.
#[test]
#[ignore = "daily"]
fn a_stonecutter_shift_click_plays_the_take_sound_once() {
    with_menu(Kind::Stonecutter, |env, menu| {
        menu.creative = false;
        menu.set_slot(env, 0, stack("granite", 60));
        let polished = menu
            .stone
            .recipes
            .iter()
            .position(|r| &*r.result.item == "minecraft:polished_granite")
            .expect("granite cuts into polished granite");
        assert!(menu.button(env, polished as i32));
        menu.click(env, 1, 0, Input::QuickMove).unwrap();
        assert_eq!(menu.slot(0), None);
        let made: u32 = (2..menu.slot_count())
            .filter_map(|i| menu.slot(i))
            .map(|s| s.count)
            .sum();
        assert_eq!(made, 60);
        assert_eq!(menu.sounds, ["minecraft:ui.stonecutter.take_result"]);
    });
}

#[test]
#[ignore = "daily"]
fn listener_safe_take_consumes_crafting_inputs() {
    with_menu(Kind::Crafting, |env, menu| {
        menu.creative = false;
        menu.set_slot(env, 1, stack("oak_log", 1));
        menu.settle(env);
        let mut view = MenuSlotView { menu, env, slot: 0 };
        let mut carried = None;
        let mut event = StackedOnOther {
            player: None,
            player_entity_id: None,
            slot: 0,
            container: MAIN,
            container_slot: 0,
            primary: true,
            direction: mod_api::StackedOnOtherDirection::Event,
            carried: CarriedAccess(&mut carried),
            clicked: &mut view,
            cancellation_result: false,
        };
        let listener = |event: &mut StackedOnOther<'_>| {
            event.carried.set(event.clicked.safe_take(4, 4));
        };
        listener(&mut event);
        assert_eq!(carried, stack("oak_planks", 4));
        assert!(menu.slot(1).is_none());
        let mut grid = vec![None; 9];
        grid[0] = stack("oak_log", 1);
        assert_eq!(
            menu.item_crafted,
            vec![(
                "minecraft:oak_planks".to_owned(),
                stack("oak_planks", 4).unwrap(),
                grid
            )]
        );
    });
}

#[test]
#[ignore = "daily"]
fn menu_slot_view_set_replaces_slot_without_consuming_crafting_grid() {
    with_menu(Kind::Crafting, |env, menu| {
        menu.creative = false;
        menu.set_slot(env, 1, stack("oak_log", 1));
        menu.settle(env);
        let mut view = MenuSlotView { menu, env, slot: 0 };
        view.set(None);
        assert!(menu.slot(0).is_none());
        // Direct `set` does not run `on_take`, so the crafting grid and crafted log stay untouched.
        assert_eq!(menu.slot(1).cloned(), stack("oak_log", 1));
        assert!(menu.item_crafted.is_empty());
    });
}

#[test]
fn quick_move_landing_routes_plain_containers() {
    for (kind, size) in [
        (Kind::Hopper, 5),
        (Kind::Dispenser, 9),
        (Kind::Chest(3), 27),
    ] {
        with_bare_menu(kind, |env, menu| {
            menu.creative = false;
            let hotbar = size + 27;
            menu.set_slot(env, hotbar, stack("stone", 3));
            assert_eq!(menu.quick_move_landing(env, hotbar), [0]);
        });
        with_bare_menu(kind, |env, menu| {
            menu.creative = false;
            menu.set_slot(env, 0, stack("stone", 3));
            assert_eq!(menu.quick_move_landing(env, 0), [size + 35]);
        });
    }
}

#[test]
#[ignore = "daily"]
fn takes_one_follows_the_slots_rules() {
    with_menu(Kind::Furnace("smelting"), |env, menu| {
        menu.creative = false;
        let (coal, cobble) = (stack("coal", 1).unwrap(), stack("cobblestone", 1).unwrap());
        let bucket = stack("bucket", 1).unwrap();
        assert!(menu.takes_one(env, 0, &cobble), "the input takes anything");
        assert!(menu.takes_one(env, 1, &coal));
        assert!(!menu.takes_one(env, 1, &cobble), "not fuel");
        assert!(!menu.takes_one(env, 2, &coal), "the output");
        menu.set_slot(env, 1, Some(bucket.clone()));
        assert!(
            !menu.takes_one(env, 1, &bucket),
            "one bucket in the fuel slot"
        );
        menu.set_slot(env, 1, stack("coal", 1));
        assert!(!menu.takes_one(env, 1, &bucket), "another item");
        assert!(menu.takes_one(env, 1, &coal));
    });
}

/// `HorseInventoryMenu`: a shift-click wears horse armour, then saddles,
/// then fills the chest; the body slot takes only what the mount may wear.
#[test]
#[ignore = "daily"]
fn mount_menu_slots_take_what_the_mount_wears() {
    with_menu(Kind::Mount(5), |env, menu| {
        menu.creative = false;
        menu.mount = Some("minecraft:donkey".into());
        // 2 saddle and body, 15 chest, then the inventory from 17.
        assert_eq!(menu.slot_count(), 2 + 15 + 36);
        let hotbar = 17 + 27;
        menu.set_slot(env, hotbar, stack("iron_horse_armor", 1));
        menu.click(env, hotbar as i32, 0, Input::QuickMove).unwrap();
        // A donkey wears no horse armour: it goes in the chest.
        assert_eq!(menu.slot(1), None);
        assert_eq!(
            menu.slot(2).map(|s| &*s.item),
            Some("minecraft:iron_horse_armor")
        );
        menu.set_slot(env, hotbar, stack("saddle", 1));
        menu.click(env, hotbar as i32, 0, Input::QuickMove).unwrap();
        assert_eq!(menu.slot(0).map(|s| &*s.item), Some("minecraft:saddle"));
        // Back out of the mount: to the inventory, from the hotbar's end.
        menu.click(env, 0, 0, Input::QuickMove).unwrap();
        assert_eq!(menu.slot(0), None);
        assert_eq!(
            menu.slot(17 + 35).map(|s| &*s.item),
            Some("minecraft:saddle")
        );
    });
    with_menu(Kind::Mount(0), |env, menu| {
        menu.creative = false;
        menu.mount = Some("minecraft:horse".into());
        let hotbar = 2 + 27;
        menu.set_slot(env, hotbar, stack("diamond_horse_armor", 1));
        menu.click(env, hotbar as i32, 0, Input::QuickMove).unwrap();
        assert_eq!(
            menu.slot(1).map(|s| &*s.item),
            Some("minecraft:diamond_horse_armor")
        );
        // No chest: dirt goes between the hotbar and the inventory.
        menu.set_slot(env, hotbar, stack("dirt", 3));
        menu.click(env, hotbar as i32, 0, Input::QuickMove).unwrap();
        assert_eq!(
            menu.slot(2).map(|s| (&*s.item, s.count)),
            Some(("minecraft:dirt", 3))
        );
        assert_eq!(menu.slot(hotbar), None);
        // Placing by hand: a saddle doesn't go in the body slot.
        menu.carried = stack("saddle", 1);
        menu.click(env, 1, 0, Input::Pickup).unwrap();
        assert_eq!(
            menu.slot(1).map(|s| &*s.item),
            Some("minecraft:diamond_horse_armor")
        );
        menu.click(env, 0, 0, Input::Pickup).unwrap();
        assert_eq!(menu.slot(0).map(|s| &*s.item), Some("minecraft:saddle"));
    });
}

/// `onEquipItem` runs from the armour and off-hand slots' `setByPlayer`
/// when the item changes: never from `Inventory.setItem` (a swap's source).
#[test]
#[ignore = "daily"]
fn armour_and_off_hand_slots_report_what_is_equipped() {
    with_menu(Kind::Inventory, |env, menu| {
        menu.creative = false;
        let name = |e: &[(&str, Option<ItemStack>)]| {
            e.iter()
                .map(|(slot, s)| format!("{slot}:{}", s.as_ref().map_or("-", |s| &*s.item)))
                .collect::<Vec<_>>()
        };
        // A shift-click puts the helmet on (InventoryMenu.quickMoveStack).
        menu.set_slot(env, 9, stack("iron_helmet", 1));
        menu.click(env, 9, 0, Input::QuickMove).unwrap();
        assert_eq!(name(&menu.equipped), ["head:minecraft:iron_helmet"]);
        // Taking it off; the same helmet back on is a change both ways.
        menu.equipped.clear();
        menu.click(env, 5, 0, Input::Pickup).unwrap();
        menu.click(env, 5, 0, Input::Pickup).unwrap();
        assert_eq!(
            name(&menu.equipped),
            ["head:-", "head:minecraft:iron_helmet"]
        );
        // F over a hotbar slot: the shield reaches the off hand by
        // Inventory.setItem, so nothing; a number key onto the off-hand
        // slot sets it by player.
        menu.equipped.clear();
        menu.set_slot(env, 36, stack("shield", 1));
        menu.click(env, 36, 40, Input::Swap).unwrap();
        assert_eq!(menu.slot(45).map(|s| &*s.item), Some("minecraft:shield"));
        assert!(menu.equipped.is_empty());
        menu.click(env, 45, 1, Input::Swap).unwrap();
        assert_eq!(name(&menu.equipped), ["offhand:-"]);
        // Other menus have no equipment slots.
        let mut chest = Menu::new(Kind::Chest(1));
        chest.set_slot(env, 0, stack("iron_helmet", 1));
        chest.click(env, 0, 0, Input::QuickMove).unwrap();
        assert!(chest.equipped.is_empty());
    });
}

#[test]
fn slot_rules_are_told_the_player_the_block_and_the_other_slots() {
    let kind = Kind::Mod(Box::leak(Box::new(crate::containers::ModMenuType {
        id: "test:context",
        slots: 2,
        data_slots: 0,
        results: vec![],
        inputs: vec![],
        links: None,
        crafting: None,
        player_equipment: false,
    })));
    let stack = ItemStack::new("minecraft:stone", 1);
    bare_env(|env| {
        let mut menu = Menu::new(kind);
        menu.set_registry_id(Some("test:context"));
        // No block: the rule refuses.
        assert!(!menu.slot_rules(env, 1, &stack, true, CONTAINER_MAX).0);
        menu.set_block_pos(Some([4, 5, 6]));
        assert!(menu.slot_rules(env, 1, &stack, true, CONTAINER_MAX).0);
        // What slot 0 holds is seen by the ask about slot 1.
        menu.set_slot(env, 0, Some(ItemStack::new("minecraft:dirt", 1)));
        assert!(!menu.slot_rules(env, 1, &stack, true, CONTAINER_MAX).0);
        // Another player's menu (player 8) is refused even at the block.
        let other = Env {
            player: Some(8),
            ..*env
        };
        menu.set_slot(env, 0, None);
        assert!(!menu.slot_rules(&other, 1, &stack, true, CONTAINER_MAX).0);
    });
}

#[test]
fn installed_slot_rules_change_mod_menu_placement() {
    use crate::native_client_hooks::test_hooks::{jumps, still_valid_asked};
    crate::native_client_hooks::test_hooks::install();
    let kind = Kind::Mod(Box::leak(Box::new(crate::containers::ModMenuType {
        id: "test:rules",
        slots: 1,
        data_slots: 0,
        results: vec![],
        inputs: vec![],
        links: None,
        crafting: None,
        player_equipment: false,
    })));
    let mut menu = Menu::new(kind);
    menu.set_registry_id(Some("test:rules"));
    let stack = ItemStack::new("minecraft:stone", 1);
    // A `/reload` builds the next context from the settings then on disk; the
    // next call sees it, and the one before it keeps its own.
    let settings = std::env::temp_dir().join(format!("horizon-rules-{}", std::process::id()));
    let file = settings.join("rules_mod/stack");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let inputs = Arc::new(LoadInputs::new(Default::default(), settings.clone()));
    let load = LoadContext::new(DataLoadOrigin::ServerDataLoad, inputs, []);
    let before = load.loop_context(LoopSide::Server, []);
    assert_eq!(before.setting("rules_mod", "stack"), None);
    bare_env_in(&before, |env| {
        assert_eq!(
            menu.slot_rules(env, 0, &stack, true, CONTAINER_MAX),
            (true, 7)
        );
    });
    std::fs::write(&file, "3").unwrap();
    let after = load.loop_context(LoopSide::Server, ["rules_mod"]);
    bare_env_in(&after, |env| {
        assert_eq!(
            menu.slot_rules(env, 0, &stack, true, CONTAINER_MAX),
            (true, 3)
        );
        // Slot 28 is hotbar 0 in this one-slot mod menu; both indices
        // refer to inventory cell 0 and the rule caps that cell at three.
        menu.set_player_item(0, Some(ItemStack::new("minecraft:stone", 8)));
        menu.click(env, 28, 0, Input::Swap).unwrap();
        assert_eq!(menu.player_item(0).unwrap().count, 8);
        assert_eq!(
            (0..menu.slot_count())
                .filter_map(|i| menu.slot(i))
                .map(|s| s.count)
                .sum::<u32>(),
            8
        );
        // The container's index 0 is distinct, despite the same index.
        menu.load_slot(0, Some(ItemStack::new("minecraft:dirt", 2)));
        menu.click(env, 0, 0, Input::Swap).unwrap();
        assert_eq!(menu.slot(0).unwrap().count, 3);
        assert_eq!(menu.player_item(0).unwrap().count, 5);
        assert_eq!(
            (0..menu.slot_count())
                .filter_map(|i| menu.slot(i))
                .map(|s| s.count)
                .sum::<u32>(),
            10
        );
    });
    bare_env_in(&before, |env| {
        assert_eq!(
            menu.slot_rules(env, 0, &stack, true, CONTAINER_MAX),
            (true, 7)
        );
    });
    // The other loop hooks read the same context: before the reload the
    // setting is missing, after it every one sees it.
    let stacked_on_other = |context: &LoopContext, menu: &mut Menu| {
        let mut canceled = false;
        bare_env_in(context, |env| {
            let mut carried = None;
            let mut view = MenuSlotView {
                menu: &mut *menu,
                env,
                slot: 0,
            };
            let mut event = StackedOnOther {
                player: None,
                player_entity_id: None,
                slot: 0,
                container: MAIN,
                container_slot: 0,
                primary: true,
                direction: mod_api::StackedOnOtherDirection::Event,
                carried: CarriedAccess(&mut carried),
                clicked: &mut view,
                cancellation_result: false,
            };
            native_item_stacked_on_other(context, &mut event, &mut canceled);
        });
        canceled
    };
    let name = |context: &LoopContext| {
        let mut displayname = crate::text::Text::literal("Alex");
        crate::lan::hub::native_player_name_format(
            context,
            &crate::text::Text::literal("Alex"),
            &mut displayname,
        );
        displayname.plain()
    };
    let tab_list = |context: &LoopContext| {
        let mut display_name = None;
        crate::lan::hub::native_player_tab_list_name_format(context, 1, "Alex", &mut display_name);
        display_name.map(|text| text.plain())
    };
    assert!(!stacked_on_other(&before, &mut menu));
    assert_eq!(name(&before), "Alex");
    assert_eq!(tab_list(&before), None);
    assert!(stacked_on_other(&after, &mut menu));
    assert_eq!(name(&after), "3");
    assert_eq!(tab_list(&after), Some("3".to_owned()));
    // The motion value hooks read it too, and change nothing without it.
    let values = |context: &LoopContext| {
        let (mut jump, mut speed, mut flying) = (0.5, 0.1, 0.02);
        let view = crate::health::LiveEntityView::bare(1, "minecraft:cow");
        crate::motion::native_living_jump_power(context, 1, "minecraft:cow", &view, &mut jump);
        crate::motion::native_living_speed(context, 1, "minecraft:cow", &view, &mut speed);
        crate::motion::native_living_flying_speed(context, 1, "minecraft:cow", &view, &mut flying);
        (jump, speed, flying)
    };
    assert_eq!(values(&before), (0.5, 0.1, 0.02));
    assert_eq!(values(&after), (1.5, 2.1, 3.02));
    // The block factors a part edits read it too, and are as the block's own without it.
    let factors = |context: &LoopContext| {
        use horizon_world::movement_properties::BlockFactorEdits;
        let edits = crate::motion::ModBlockFactors(context);
        let state = horizon_world::registry::BlockStateId(0);
        (edits.jump(state, 0.5), edits.speed(state, 0.4))
    };
    assert_eq!(factors(&before), (0.5, 0.4));
    assert_eq!(factors(&after), (4.5, 5.4));
    // The ladder test of a block reads it too.
    let ladder = |context: &LoopContext| {
        let mut ladder = false;
        crate::motion::native_is_ladder(
            context,
            1,
            horizon_core::position::BlockPos::new(0, 0, 0),
            horizon_world::registry::BlockStateId(0),
            &mut ladder,
        );
        ladder
    };
    assert!(!ladder(&before));
    assert!(ladder(&after));
    // So does the block under an open trapdoor.
    let trapdoor_ladder = |context: &LoopContext| {
        let mut climbable = false;
        crate::motion::ladder::native_makes_open_trapdoor_above_climbable(
            context,
            horizon_world::registry::BlockStateId(0),
            horizon_core::position::BlockPos::new(0, 0, 0),
            horizon_world::registry::BlockStateId(0),
            &mut climbable,
        );
        climbable
    };
    assert!(!trapdoor_ladder(&before));
    assert!(trapdoor_ladder(&after));
    // A block's friction reads it too; an answer that is NaN or outside 0..=2 keeps the
    // block's own.
    let friction = |context: &LoopContext, kind: &str| {
        let mut friction = 0.6;
        crate::motion::native_friction(
            context,
            1,
            kind,
            horizon_core::position::BlockPos::new(0, 0, 0),
            horizon_world::registry::BlockStateId(0),
            &mut friction,
        );
        friction
    };
    assert_eq!(friction(&before, "minecraft:player"), 0.6);
    assert_eq!(friction(&after, "minecraft:player"), 0.98);
    assert_eq!(friction(&after, "minecraft:cow"), 0.6);
    assert_eq!(friction(&after, "minecraft:item"), 0.6);
    // The edge backoff and the fluid current read it too.
    let movement = |context: &LoopContext| {
        let (mut staying, mut flow) = (false, [0.25, 0.0, 0.0]);
        crate::motion::native_player_stays_on_ground_surface(context, 1, &mut staying);
        crate::motion::native_fluid_flow(
            context,
            "minecraft:water",
            horizon_core::position::BlockPos::new(0, 0, 0),
            &mut flow,
        );
        (staying, flow[0])
    };
    assert_eq!(movement(&before), (false, 0.25));
    assert_eq!(movement(&after), (true, 1.25));
    // A block's sound type reads it too, with the entity and the cause it was asked for.
    let stone = crate::blocks::Sounds {
        volume: 1.0,
        pitch: 1.0,
        break_sound: "minecraft:block.stone.break".into(),
        step: "minecraft:block.stone.step".into(),
        place: "minecraft:block.stone.place".into(),
        hit: "minecraft:block.stone.hit".into(),
        fall: "minecraft:block.stone.fall".into(),
    };
    let sound_world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    let sound_registry = horizon_world::registry::BlockRegistry::from_facts_json(
        br#"{"defaults":{"minecraft:air":0},"states":[["",true,false,"",{"id":"minecraft:air"}]]}"#
            .as_slice(),
    )
    .unwrap();
    let step = |context: &LoopContext, kind: &str, cause| {
        let level = crate::block_sounds::SoundLevel {
            loop_context: context,
            world: &sound_world,
            registry: &sound_registry,
            facts: None,
            fluid_tables: None,
            behaviours: None,
            biomes: None,
            items: None,
            block_registries: None,
            enabled_features: None,
            api_level: None,
            dimension: horizon_core::dimension::Dimension::Overworld,
            raining: false,
            client_side: context.side() == LoopSide::Client,
        };
        let mut sound = crate::block_sounds::own(&stone);
        crate::native_client_hooks::sound_type_v2(
            &level,
            horizon_core::position::BlockPos::new(0, 0, 0),
            horizon_world::registry::BlockStateId(0),
            Some((1, kind)),
            cause,
            &mut sound,
        );
        (sound.step.to_string(), sound.volume)
    };
    let (own, answered) = (
        ("minecraft:block.stone.step".to_owned(), 1.0),
        ("rules_mod:block.rules.step".to_owned(), 2.0),
    );
    use mod_api::BlockSoundCause::{Place, Step};
    assert_eq!(step(&before, "minecraft:player", Step), own);
    assert_eq!(step(&after, "minecraft:player", Step), answered);
    assert_eq!(step(&after, "minecraft:cow", Step), own);
    assert_eq!(step(&after, "minecraft:player", Place), own);
    // Fall, trample, jump and the ender teleport read it as well.
    let landing = |context: &LoopContext| {
        let (mut distance, mut multiplier, mut cancel) = (3.0, 1.0, false);
        crate::landing::native_living_fall(
            context,
            1,
            "minecraft:cow",
            &mut distance,
            &mut multiplier,
            &mut cancel,
        );
        let mut trample = false;
        crate::landing::native_farmland_trample(context, 1, [0, 0, 0], 0, 1.0, &mut trample);
        let (mut target, mut teleport) = ([1.0, 2.0, 3.0], false);
        crate::mobs::enderman::native_ender_entity_teleport(
            context,
            1,
            "minecraft:enderman",
            [0.0; 3],
            &mut target,
            &mut teleport,
        );
        crate::motion::native_living_jump(context, 1, "minecraft:cow");
        (distance, multiplier, cancel, trample, target, teleport)
    };
    assert_eq!(
        landing(&before),
        (3.0, 1.0, false, false, [1.0, 2.0, 3.0], false)
    );
    assert_eq!(
        landing(&after),
        (4.0, 2.0, false, true, [1.0, 3.0, 3.0], true)
    );
    assert_eq!(jumps(), 2);
    // Heal and drown read it as well.
    let health = |context: &LoopContext| {
        let (mut amount, mut cancel) = (2.0, false);
        let view = crate::health::LiveEntityView::bare(1, "minecraft:cow");
        crate::hunger::native_living_heal(context, 1, &view, &mut amount, &mut cancel);
        let (mut drowning, mut damage, mut cancel_drown) = (false, 2.0, false);
        crate::breathing::native_living_drown(
            context,
            1,
            "minecraft:zombie",
            &mut drowning,
            &mut damage,
            &mut 8,
            &mut cancel_drown,
        );
        (amount, cancel, drowning, damage)
    };
    assert_eq!(health(&before), (2.0, false, false, 2.0));
    assert_eq!(health(&after), (3.0, true, true, 3.0));
    // A listener that sets `bubble_count` to 0: a drowning player takes the
    // damage and shows no bubbles (`drown_bubbles` sends nothing for 0).
    let gasp = crate::breathing::Breath {
        can_breathe: false,
        consume: 1,
        refill: 0,
    };
    let mut air = -19;
    let drowned =
        crate::breathing::drown(&after, 3, "minecraft:player", &mut air, 300, gasp, true).unwrap();
    assert_eq!((drowned.damage, drowned.bubbles, air), (Some(3.0), 0, 0));
    // A listener's `consume` of `i32::MAX` saturates instead of overflowing.
    assert_eq!(
        crate::breathing::apply(
            -19,
            300,
            crate::breathing::Breath {
                can_breathe: false,
                consume: i32::MAX,
                refill: 0,
            },
        ),
        (0, true)
    );
    // A server's block menu: the game's `stillValid` answer arrives first and
    // the parts on its mod menu type may change it; a vanilla menu type never
    // asks them, and a menu whose block entity is gone closes without asking.
    let mod_type: &'static crate::containers::ModMenuType =
        Box::leak(Box::new(crate::containers::ModMenuType {
            id: "test:rules",
            slots: 27,
            data_slots: 0,
            results: vec![],
            inputs: vec![],
            links: None,
            crafting: None,
            player_equipment: false,
        }));
    let still_valid = |context: &LoopContext,
                       mod_type: Option<&'static crate::containers::ModMenuType>,
                       registry_id: &str,
                       k: (i32, i32, i32),
                       entity: bool| {
        let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
        if entity {
            world
                .block_entities
                .insert(k, crate::containers::BlockEntity::Chest(vec![None; 27]));
        }
        let guest = crate::lan::menu::tests::guest();
        let menu = crate::lan::menu::Menu {
            window: 1,
            kind: 2,
            pos: Some(k),
            slots: crate::lan::menu::Slots::Block(k),
            size: 27,
            state: 0,
            sent: Vec::new(),
            drag: None,
            sent_data: Vec::new(),
            hidden: Vec::new(),
            mod_type,
            registry_id: registry_id.into(),
            craft: None,
            links: Vec::new(),
            asks_still_valid: crate::lan::menu::asks_still_valid(mod_type, registry_id),
            block_entity_generation: None,
        };
        menu.still_valid(context, &world, &guest)
    };
    let asked = still_valid_asked;
    // The guest's eyes are at (0, 65.62, 0), its reach 4.5 plus 4: a chest 3
    // blocks away stays open, one 20 blocks away closes, and a vanilla menu
    // type asks no part either way, though one answers for it.
    assert!(crate::lan::menu::asks_still_valid(
        Some(mod_type),
        "minecraft:generic_9x3"
    ));
    let (near, far) = ((0, 64, 3), (0, 64, 20));
    assert!(still_valid(
        &after,
        None,
        "minecraft:generic_9x3",
        near,
        true
    ));
    assert!(!still_valid(
        &after,
        None,
        "minecraft:generic_9x3",
        far,
        true
    ));
    assert_eq!(asked(), 0);
    // The part keeps the far menu open, or closes the near one.
    assert!(still_valid(&after, Some(mod_type), "test:rules", far, true));
    assert!(!still_valid(
        &before,
        Some(mod_type),
        "test:rules",
        near,
        true
    ));
    assert_eq!(asked(), 2);
    // Gone: closed whatever the part would answer, and the part is not asked.
    assert!(!still_valid(
        &after,
        Some(mod_type),
        "test:rules",
        far,
        false
    ));
    assert_eq!(asked(), 2);
    std::fs::remove_dir_all(&settings).unwrap();
}
