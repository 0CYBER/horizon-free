/// A cancelled `AnvilCraftEvent.Pre` refuses the take: the result sits in
/// its slot, both inputs and the cost are as they were, and neither the
/// cursor nor the inventory holds the item (no dupe).
#[test]
fn a_cancelled_anvil_craft_leaves_the_menu_as_it_was() {
    let root = std::env::temp_dir().join(format!("horizon-anvil-cancel-{}", std::process::id()));
    let data = MenuData::temporary(&root);
    let loop_context = crate::test_resources::loop_context(LoopSide::Server);
    let env = &data.env(&loop_context);
    // Both a pick-up onto the cursor and a shift-click into the inventory.
    for input in [Input::Pickup, Input::QuickMove] {
        let mut menu = Menu::new(Kind::Anvil);
        menu.creative = false;
        menu.levels = 10;
        menu.anvil_hook = true;
        menu.set_slot(env, 0, stack("iron_sword", 1));
        menu.set_slot(env, 1, stack("iron_ingot", 2));
        menu.set_slot(env, 2, stack("iron_sword", 1));
        menu.data[0] = 3;
        let before = (
            menu.slot(0).cloned(),
            menu.slot(1).cloned(),
            menu.slot(2).cloned(),
        );
        let undo = menu.anvil_undo();
        menu.click(env, 2, 0, input).unwrap();
        // The take waits for the mods, and the click moved the result.
        let craft = menu.anvil_craft.take().expect("the take is deferred");
        assert_eq!(craft.output, before.2.clone().unwrap());
        assert_eq!(craft.xp_cost, 3);
        assert_eq!(menu.slot(2), None);
        assert_eq!(menu.data[0], 3);
        menu.anvil_craft = Some(craft);
        menu.anvil_cancel(undo);
        assert_eq!(
            (
                menu.slot(0).cloned(),
                menu.slot(1).cloned(),
                menu.slot(2).cloned()
            ),
            before
        );
        assert_eq!(menu.data[0], 3);
        assert_eq!(menu.level_change, 0);
        assert_eq!(menu.carried, None);
        assert!((0..36).all(|i| menu.player_item(i).is_none()));
        assert!(menu.anvil_craft.is_none() && menu.dropped.is_empty());
    }
}

/// Taking an anvil result with `anvil_hook` enabled captures the menu's
/// experience level cost before `anvil_take` clears `data[0]`, so both
/// `anvil_craft_pre` and `anvil_craft_post` see the same pre-take `xp_cost`.
#[test]
fn an_anvil_craft_captures_xp_cost_before_take_clears_it() {
    let root = std::env::temp_dir().join(format!("horizon-anvil-cost-{}", std::process::id()));
    let data = MenuData::temporary(&root);
    let loop_context = crate::test_resources::loop_context(LoopSide::Server);
    let env = &data.env(&loop_context);
    let mut menu = Menu::new(Kind::Anvil);
    menu.creative = false;
    menu.levels = 20;
    menu.anvil_hook = true;
    menu.set_slot(env, 0, stack("iron_sword", 1));
    menu.set_slot(env, 1, stack("iron_ingot", 2));
    menu.set_slot(env, 2, stack("iron_sword", 1));
    menu.data[0] = 7;

    menu.click(env, 2, 0, Input::Pickup).unwrap();
    let craft = menu.anvil_craft.take().expect("the take is deferred");
    assert_eq!(craft.xp_cost, 7);
    assert_eq!(menu.data[0], 7);

    menu.anvil_take(env);
    assert_eq!(menu.data[0], 0);
    assert_eq!(menu.level_change, -7);
    assert_eq!(craft.xp_cost, 7);
}

/// A mod menu type: three slots, then a result (slot 3).
fn mod_menu() -> Kind {
    Kind::Mod(Box::leak(Box::new(crate::containers::ModMenuType {
        id: "test:press",
        slots: 4,
        data_slots: 0,
        results: vec![3],
        inputs: vec![],
        links: None,
        crafting: None,
        player_equipment: false,
    })))
}

/// A mod menu type's result takes nothing in by a click, a drag, a swap
/// or a shift-click (`Slot.mayPlace`), not even a top-up of its own item,
/// and gives what it holds. A slot its screen leaves out takes no click.
#[test]
fn a_mod_menu_result_is_take_only() {
    // No game data: an item table of no items, each stacking to 64.
    let root = std::env::temp_dir().join(format!("horizon-mod-menu-{}", std::process::id()));
    let data = MenuData::temporary(&root);
    let loop_context = crate::test_resources::loop_context(LoopSide::Server);
    let env = &data.env(&loop_context);
    let menu = &mut Menu::new(mod_menu());
    {
        menu.creative = false;
        let n = |s: Option<&ItemStack>| s.map(|s| s.count);
        // 0..4 the mod's, 4..31 inventory, 31..40 hotbar.
        menu.carried = stack("stick", 4);
        menu.click(env, 3, 0, Input::Pickup).unwrap();
        menu.click(env, 0, 0, Input::Pickup).unwrap();
        assert_eq!((n(menu.slot(3)), n(menu.slot(0))), (None, Some(4)));
        // The carried ingots take the result's one instead of going in.
        menu.put(env, 3, stack("iron_ingot", 1));
        menu.carried = stack("iron_ingot", 2);
        menu.click(env, 3, 0, Input::Pickup).unwrap();
        assert_eq!((n(menu.slot(3)), n(menu.carried.as_ref())), (None, Some(3)));
        // A drag over 1 to 3 passes the result by.
        menu.carried = stack("dirt", 4);
        for (slot, button) in [(-999, 0), (1, 1), (2, 1), (3, 1), (-999, 2)] {
            menu.click(env, slot, button, Input::QuickCraft).unwrap();
        }
        let held = |m: &Menu| [0, 1, 2, 3].map(|s| n(m.slot(s)));
        assert_eq!(held(menu), [Some(4), Some(2), Some(2), None]);
        // A shift-click from the hotbar tops up no result, and a hotbar
        // key puts nothing in it but takes from it into an empty slot.
        menu.put(env, 3, stack("iron_ingot", 1));
        menu.set_player_item(0, stack("iron_ingot", 3));
        menu.click(env, 31, 0, Input::QuickMove).unwrap();
        menu.click(env, 3, 0, Input::Swap).unwrap();
        assert_eq!(
            (n(menu.slot(3)), n(menu.player_item(0))),
            (Some(1), Some(3))
        );
        menu.click(env, 3, 1, Input::Swap).unwrap();
        assert_eq!((n(menu.slot(3)), n(menu.player_item(1))), (None, Some(1)));
        // F takes it into an empty off hand, and a double click collects from it.
        menu.put(env, 3, stack("iron_ingot", 2));
        menu.click(env, 3, 40, Input::Swap).unwrap();
        assert_eq!((n(menu.slot(3)), n(menu.player_item(40))), (None, Some(2)));
        menu.put(env, 3, stack("iron_ingot", 2));
        menu.set_player_item(0, None);
        menu.set_player_item(1, None);
        menu.carried = stack("iron_ingot", 1);
        menu.click(env, 4, 0, Input::PickupAll).unwrap();
        assert_eq!((n(menu.slot(3)), n(menu.carried.as_ref())), (None, Some(3)));
        // A hidden slot takes neither a click nor a shift-click.
        menu.set_player_item(0, stack("iron_ingot", 3));
        menu.put(env, 0, None);
        menu.hide_slot(0);
        menu.carried = stack("stone", 1);
        menu.click(env, 0, 0, Input::Pickup).unwrap();
        menu.click(env, 31, 0, Input::QuickMove).unwrap();
        assert_eq!((n(menu.slot(0)), n(menu.player_item(0))), (None, Some(3)));
    }
}

fn equippable_stack(item: &str, count: u32, slot: &str) -> ItemStack {
    let mut s = ItemStack::new(item, count);
    s.data_mut().set_other(
        "minecraft:equippable",
        Some(horizon_core::nbt::Tag::compound([(
            "slot",
            horizon_core::nbt::Tag::String(slot.into()),
        )])),
    );
    s
}

fn mod_equipment_kind(player_equipment: bool) -> Kind {
    Kind::Mod(Box::leak(Box::new(crate::containers::ModMenuType {
        id: "test:charger",
        slots: 2,
        data_slots: 0,
        results: vec![],
        inputs: vec![],
        links: None,
        crafting: None,
        player_equipment,
    })))
}

#[test]
fn a_mod_menus_equipment_slots_are_the_players_armour_and_off_hand() {
    let root = std::env::temp_dir().join(format!("horizon-mod-equip-{}", std::process::id()));
    let data = MenuData::temporary(&root);
    let loop_context = crate::test_resources::loop_context(LoopSide::Server);
    let env = &data.env(&loop_context);
    let plain = Menu::new(mod_equipment_kind(false));
    assert_eq!(plain.slot_count(), 38);

    let mut menu = Menu::new(mod_equipment_kind(true));
    menu.creative = false;
    assert_eq!(menu.slot_count(), 43);

    // Slot 38 (head) rejects non-head items and accepts at most one helmet.
    menu.carried = Some(ItemStack::new("minecraft:stone", 4));
    menu.click(env, 38, 0, Input::Pickup).unwrap();
    assert_eq!(menu.slot(38), None);
    assert_eq!(menu.carried.as_ref().map(|s| s.count), Some(4));

    menu.carried = Some(equippable_stack("minecraft:iron_helmet", 2, "head"));
    menu.click(env, 38, 0, Input::Pickup).unwrap();
    assert_eq!(
        menu.slot(38).map(|s| (&*s.item, s.count)),
        Some(("minecraft:iron_helmet", 1))
    );
    assert_eq!(
        menu.player_item(39).map(|s| (&*s.item, s.count)),
        Some(("minecraft:iron_helmet", 1))
    );
    assert_eq!(menu.carried.as_ref().map(|s| s.count), Some(1));

    // Slot 42 (off-hand) holds a full stack and writes Inventory 40.
    menu.carried = Some(ItemStack::new("minecraft:torch", 16));
    menu.click(env, 42, 0, Input::Pickup).unwrap();
    assert_eq!(
        menu.player_item(40).map(|s| (&*s.item, s.count)),
        Some(("minecraft:torch", 16))
    );
    assert_eq!(menu.carried, None);

    // The appended player slots are never the block's contents: exports
    // stop at the declared container count, and loading container items
    // cannot overwrite the armour or off-hand.
    assert_eq!(menu.container_items().len(), 2);
    assert!(menu.container_items().iter().all(Option::is_none));
    menu.load_container(
        env,
        &[
            Some(ItemStack::new("minecraft:stone", 3)),
            Some(ItemStack::new("minecraft:dirt", 5)),
            Some(ItemStack::new("minecraft:sand", 7)),
        ],
    );
    assert_eq!(menu.container_items().len(), 2);
    assert_eq!(
        menu.slot(0).map(|s| (&*s.item, s.count)),
        Some(("minecraft:stone", 3))
    );
    assert_eq!(
        menu.slot(38).map(|s| (&*s.item, s.count)),
        Some(("minecraft:iron_helmet", 1))
    );
    assert_eq!(
        menu.player_item(40).map(|s| (&*s.item, s.count)),
        Some(("minecraft:torch", 16))
    );
    assert_eq!(menu.player_item(9), None);
}

#[test]
fn a_shift_click_in_a_mod_menu_fills_the_container_then_the_equipment() {
    let root = std::env::temp_dir().join(format!("horizon-mod-equip-quick-{}", std::process::id()));
    let data = MenuData::temporary(&root);
    let loop_context = crate::test_resources::loop_context(LoopSide::Server);
    let env = &data.env(&loop_context);
    let mut menu = Menu::new(mod_equipment_kind(true));
    menu.creative = false;
    // Fill container slots 0 and 1 so container refuses new items.
    menu.put(env, 0, Some(ItemStack::new("minecraft:cobblestone", 64)));
    menu.put(env, 1, Some(ItemStack::new("minecraft:cobblestone", 64)));
    menu.equipped.clear();

    // Shift-click helmet from inventory slot 2 (Inventory 9) -> equips to head (slot 38).
    menu.set_player_item(
        9,
        Some(equippable_stack("minecraft:diamond_helmet", 1, "head")),
    );
    menu.click(env, 2, 0, Input::QuickMove).unwrap();
    assert_eq!(menu.slot(2), None);
    assert_eq!(
        menu.slot(38).map(|s| &*s.item),
        Some("minecraft:diamond_helmet")
    );
    assert!(menu.equipped.iter().any(|(slot, _)| *slot == "head"));

    // Occupied head slot refuses a second helmet.
    menu.set_player_item(
        9,
        Some(equippable_stack("minecraft:iron_helmet", 1, "head")),
    );
    menu.click(env, 2, 0, Input::QuickMove).unwrap();
    assert_eq!(
        menu.slot(2).map(|s| &*s.item),
        Some("minecraft:iron_helmet")
    );

    // Shift-click off-hand equippable item -> goes to empty off-hand (slot 42).
    menu.set_player_item(10, Some(equippable_stack("minecraft:shield", 1, "offhand")));
    menu.click(env, 3, 0, Input::QuickMove).unwrap();
    assert_eq!(menu.slot(3), None);
    assert_eq!(menu.slot(42).map(|s| &*s.item), Some("minecraft:shield"));

    // Shift-click from head slot (38) returns the helmet to the inventory.
    menu.click(env, 38, 0, Input::QuickMove).unwrap();
    assert_eq!(menu.slot(38), None);
    assert_eq!(
        menu.player_item(10).map(|s| &*s.item),
        Some("minecraft:diamond_helmet")
    );

    // Without `player_equipment`, a full container does not equip anything.
    let mut plain = Menu::new(mod_equipment_kind(false));
    plain.creative = false;
    plain.put(env, 0, Some(ItemStack::new("minecraft:cobblestone", 64)));
    plain.put(env, 1, Some(ItemStack::new("minecraft:cobblestone", 64)));
    plain.set_player_item(
        9,
        Some(equippable_stack("minecraft:diamond_helmet", 1, "head")),
    );
    plain.click(env, 2, 0, Input::QuickMove).unwrap();
    assert_eq!(
        plain.slot(2).map(|s| &*s.item),
        Some("minecraft:diamond_helmet")
    );
    assert_eq!(plain.player_item(39), None);
}

#[test]
fn a_mod_menus_armour_slot_keeps_cursed_armour_on_outside_creative() {
    let root = std::env::temp_dir().join(format!("horizon-mod-equip-curse-{}", std::process::id()));
    let mut data = MenuData::temporary(&root);
    let definition = serde_json::json!({"effects":{"minecraft:prevent_armor_change":{}}});
    data.enchantments = data
        .enchantments
        .with_entries([("minecraft:binding_curse", &definition)])
        .unwrap()
        .unwrap();
    let loop_context = crate::test_resources::loop_context(LoopSide::Server);
    let env = &data.env(&loop_context);
    let mut chest = equippable_stack("minecraft:iron_chestplate", 1, "chest");
    chest.set_crafting_enchantments(vec![("minecraft:binding_curse".into(), 1)]);

    let mut menu = Menu::new(mod_equipment_kind(true));
    menu.creative = false;
    menu.set_player_item(38, Some(chest));

    // Survival pickup and shift-click both keep cursed armour on.
    menu.click(env, 39, 0, Input::Pickup).unwrap();
    assert!(menu.slot(39).is_some() && menu.carried.is_none());
    menu.click(env, 39, 0, Input::QuickMove).unwrap();
    assert!(menu.slot(39).is_some());

    // Creative mode lets the player remove it.
    menu.creative = true;
    menu.click(env, 39, 0, Input::Pickup).unwrap();
    assert!(menu.slot(39).is_none() && menu.carried.is_some());
}

/// A mod menu type laid out as `CraftingMenu`: the result in slot 0, the
/// grid in 1 to 9, as many container slots as the table's.
pub(crate) fn mod_crafting_table() -> Kind {
    Kind::Mod(Box::leak(Box::new(crate::containers::ModMenuType {
        id: "test:station",
        slots: 10,
        data_slots: 0,
        results: vec![],
        inputs: vec![],
        links: None,
        crafting: Some(crate::containers::ModCrafting {
            grid: 1,
            size: 3,
            result: 0,
        }),
        player_equipment: false,
    })))
}

/// Everything a click leaves: the slots, the cursor, the drops and the
/// recipes crafted.
type Seen = (
    Vec<Option<ItemStack>>,
    Option<ItemStack>,
    Vec<ItemStack>,
    Vec<(String, Vec<Option<ItemStack>>)>,
);
fn seen(menu: &mut Menu) -> Seen {
    (
        (0..menu.slot_count())
            .map(|s| menu.slot(s).cloned())
            .collect(),
        menu.carried.clone(),
        std::mem::take(&mut menu.dropped),
        std::mem::take(&mut menu.crafted),
    )
}

/// A mod menu type's crafting grid crafts as the crafting table does
/// (`CraftingMenu`, which `tools/test_menu_click_parity.py` pins to
/// vanilla): the same clicks on both leave the same slots, cursor, drops
/// and crafted recipes, remainders and shift-crafting included.
#[test]
#[ignore = "daily"]
fn a_mod_crafting_grid_crafts_as_the_crafting_table() {
    type Step = (&'static [(usize, &'static str, u32)], i32, i32, Input);
    let steps: [Step; 7] = [
        // Planks over planks: sticks, taken one craft at a time.
        (
            &[(1, "oak_planks", 5), (4, "oak_planks", 3)],
            0,
            0,
            Input::Pickup,
        ),
        (&[], 0, 1, Input::Pickup),
        // A cursor of sticks takes one more craft; then shift-crafting
        // makes as many as the grid allows.
        (&[], 0, 0, Input::QuickMove),
        // Cake: the milk buckets leave their buckets behind.
        (
            &[
                (1, "milk_bucket", 1),
                (2, "milk_bucket", 1),
                (3, "milk_bucket", 1),
                (4, "sugar", 1),
                (5, "egg", 1),
                (6, "sugar", 1),
                (7, "wheat", 1),
                (8, "wheat", 1),
                (9, "wheat", 1),
            ],
            0,
            0,
            Input::QuickMove,
        ),
        // Shift-clicks from the inventory fill the grid first.
        (&[(9 + 10, "oak_log", 3)], 19, 0, Input::QuickMove),
        (&[], 0, 0, Input::QuickMove),
        // A number key takes the result into the hotbar.
        (&[(1, "stone", 3), (4, "stick", 2)], 0, 5, Input::Swap),
    ];
    with_menu(Kind::Crafting, |env, table| {
        let station = &mut Menu::new(mod_crafting_table());
        assert_eq!(station.slot_count(), table.slot_count());
        for (k, (put, slot, button, input)) in steps.into_iter().enumerate() {
            for menu in [&mut *table, &mut *station] {
                for &(s, item, n) in put {
                    menu.set_slot(env, s, stack(item, n));
                }
                menu.click(env, slot, button, input).unwrap();
            }
            let (expected, got) = (seen(table), seen(station));
            assert_eq!(got, expected, "step {k}");
            if k == 0 {
                assert!(got.1.is_some(), "the sticks were crafted");
            }
            if k == 3 {
                assert!(got.3.iter().any(|(id, _)| id.ends_with("cake")));
                assert!(
                    got.0[1]
                        .as_ref()
                        .is_some_and(|b| &*b.item == "minecraft:bucket")
                );
            }
        }
    });
}

/// Extra sources (`native_recipe_sources`) count as more inventory: the
/// grid fills as the table's does when the player holds what the sources
/// hold, the inventory gives first, then the sources in order, and a
/// refused transfer leaves them as they were.
#[test]
#[ignore = "daily"]
fn recipe_placement_takes_from_the_sources_after_the_inventory() {
    with_menu(Kind::Crafting, |env, table| {
        let station = &mut Menu::new(mod_crafting_table());
        table.set_player_item(0, stack("oak_planks", 10));
        station.set_player_item(0, stack("oak_planks", 1));
        station.sources = vec![
            vec![None, stack("dirt", 5)],
            vec![stack("oak_planks", 2), stack("oak_planks", 7)],
        ];
        for menu in [&mut *table, &mut *station] {
            menu.place_recipe(env, "minecraft:crafting_table", false, false, None);
        }
        let grid = |m: &Menu| (0..10).map(|s| m.slot(s).cloned()).collect::<Vec<_>>();
        assert_eq!(grid(station), grid(table));
        assert_eq!(station.slot(0), stack("crafting_table", 1).as_ref());
        // 1 from the inventory, then 2 and 1 from the second source.
        assert_eq!(station.player_item(0), None);
        assert_eq!(
            station.sources,
            vec![
                vec![None, stack("dirt", 5)],
                vec![None, stack("oak_planks", 6)]
            ]
        );
        // A furnace needs 8 cobblestone, which no one has: nothing moves.
        let before = station.sources.clone();
        let refused = station.transfer_recipe(env, "minecraft:furnace", false);
        assert_eq!(refused, Err(place::TransferError::Missing));
        assert_eq!(station.sources, before);
    });
}

/// The block entity holds a crafting grid but never its result: loading
/// its slots shows what they craft, and the slots it keeps leave the
/// result out.
#[test]
#[ignore = "daily"]
fn a_mod_crafting_result_is_the_menus_own() {
    with_menu(mod_crafting_table(), |env, menu| {
        let mut items = vec![None; 10];
        items[0] = stack("diamond", 1);
        items[1] = stack("oak_log", 1);
        menu.load_container(env, &items);
        assert_eq!(menu.slot(0), stack("oak_planks", 4).as_ref());
        let kept = menu.container_items();
        assert_eq!(kept[0], None);
        assert_eq!(kept[1], stack("oak_log", 1));
    });
}

#[test]
fn a_quick_craft_drag_previews_each_slot_and_the_rest_in_hand() {
    with_bare_menu(Kind::Inventory, |env, menu| {
        // 9 + 36 player slots: 9 is the first main inventory slot.
        menu.set_slot(env, 10, stack("stone", 60));
        menu.set_slot(env, 11, stack("dirt", 1));
        menu.carried = stack("stone", 20);
        // shouldAddSlotToQuickCraft: same item or empty, placeable, not the result.
        assert!(menu.quick_craft_accepts(env, 9, 0, 0));
        assert!(menu.quick_craft_accepts(env, 10, 0, 1));
        assert!(!menu.quick_craft_accepts(env, 11, 0, 1));
        assert!(!menu.quick_craft_accepts(env, 0, 0, 1));
        // Stone has no place in an armor slot (5).
        assert!(!menu.quick_craft_accepts(env, 5, 0, 1));
        // A right drag stops once every carried item has a slot.
        assert!(!menu.quick_craft_accepts(env, 12, 1, 20));
        // A left drag over three slots: 6 each, the 60 capped at 64 (yellow), 2 + 4 left.
        assert_eq!(menu.quick_craft_preview(env, 0, &[9]), None);
        let (shown, left) = menu.quick_craft_preview(env, 0, &[9, 10, 12]).unwrap();
        assert_eq!(
            shown,
            vec![Some((6, false)), Some((64, true)), Some((6, false))]
        );
        assert_eq!(left, 20 - 6 - 4 - 6);
        // A right drag: one each.
        let (shown, left) = menu.quick_craft_preview(env, 1, &[9, 10]).unwrap();
        assert_eq!(shown, vec![Some((1, false)), Some((61, false))]);
        assert_eq!(left, 18);
    });
}

#[test]
fn item_picker_quick_move_deletes_a_hotbar_stack() {
    with_picker("stone", |env, menu| {
        menu.set_slot(env, 45, stack("dirt", 12));
        menu.set_slot(env, 46, stack("dirt", 5));
        menu.click(env, 45, 0, Input::QuickMove).unwrap();
        assert_eq!(menu.player_item(0), None);
        // Nothing moves anywhere: the other hotbar stack and the tab stay.
        assert_eq!(menu.player_item(1), stack("dirt", 5).as_ref());
        assert_eq!(menu.slot(0), stack("stone", 1).as_ref());
        assert_eq!(menu.carried, None);
    });
}

#[test]
fn item_picker_drags_and_pickup_all_skip_the_display_slots() {
    with_picker("dirt", |env, menu| {
        // A right-drag over a display slot and two hotbar slots.
        menu.carried = stack("dirt", 10);
        for (slot, header) in [(-999, 0), (3, 1), (45, 1), (47, 1), (-999, 2)] {
            menu.click(env, slot, header | (1 << 2), Input::QuickCraft)
                .unwrap();
        }
        assert_eq!(menu.player_item(0), stack("dirt", 1).as_ref());
        assert_eq!(menu.player_item(2), stack("dirt", 1).as_ref());
        assert_eq!(menu.slot(3), stack("dirt", 1).as_ref());
        assert_eq!(menu.carried, stack("dirt", 8));
        // A double click gathers from the hotbar only.
        menu.click(env, 48, 0, Input::PickupAll).unwrap();
        assert_eq!(menu.carried, stack("dirt", 10));
        assert_eq!(menu.player_item(0), None);
        assert_eq!(menu.slot(0), stack("dirt", 1).as_ref());
    });
}

/// #1737: a Shift+Right-Click quick move in a chest (a double chest's
/// 54 slots) moves the stack and leaves the menu's state clean, so the
/// next quick move still moves its stack and the inventory still
/// answers.
#[test]
fn a_chest_quick_move_keeps_the_next_one_working() {
    with_bare_menu(Kind::Chest(6), |env, menu| {
        menu.creative = false;
        // The hotbar holds two stacks; the chest is empty.
        menu.set_slot(env, 81, stack("cobblestone", 64));
        menu.set_slot(env, 82, stack("dirt", 32));
        // Shift+Right-Click on the hotbar: the stack goes into the chest.
        menu.click(env, 81, 1, Input::QuickMove).unwrap();
        assert_eq!(menu.slot(81), None);
        assert_eq!(menu.slot(0).map(|s| s.count), Some(64));
        // Nothing is left on the cursor and no quick craft is running.
        assert_eq!(menu.carried, None);
        assert_eq!(menu.quick_status, 0);
        // The next quick move still works.
        menu.click(env, 82, 1, Input::QuickMove).unwrap();
        assert_eq!(menu.slot(82), None);
        assert_eq!(menu.slot(1).map(|s| s.count), Some(32));
        assert_eq!(menu.carried, None);
        assert_eq!(menu.quick_status, 0);
    });
}

/// #6907: a drag in progress is seen from outside the menu, and a
/// quick move during it only ends the drag (`doClick`'s resetQuickCraft).
#[test]
fn a_quick_move_during_a_drag_only_ends_it() {
    with_bare_menu(Kind::Chest(3), |env, menu| {
        menu.creative = false;
        menu.set_slot(env, 27, stack("dirt", 10));
        menu.carried = stack("cobblestone", 64);
        assert!(!menu.quick_crafting());
        // Start a left drag, then drag across chest slot 0.
        menu.click(env, -999, 0, Input::QuickCraft).unwrap();
        menu.click(env, 0, 1, Input::QuickCraft).unwrap();
        assert!(menu.quick_crafting());
        // A shift-click now moves nothing and ends the drag.
        menu.click(env, 27, 0, Input::QuickMove).unwrap();
        assert!(!menu.quick_crafting());
        assert_eq!(menu.slot(27).map(|s| s.count), Some(10));
        assert_eq!(menu.slot(0), None);
    });
}

/// #1832: a potion taken from the creative inventory and put in the
/// hotbar keeps its `PotionContents` (the brew), as vanilla's
/// `PotionContents.createItemStack` builds it: the item tab's stack is
/// the real one, and the hotbar slot holds it as it is.
#[test]
fn a_creative_potion_keeps_its_contents_in_the_hotbar() {
    let snbt = r#"{components:{"minecraft:potion_contents":{potion:"minecraft:swiftness"}},count:1,id:"minecraft:potion"}"#;
    let potion = crate::item_data::parse_stack(snbt).unwrap().unwrap();
    assert_eq!(potion.potion(), Some("minecraft:swiftness"));
    // The creative screen hands the stack over...
    let mut carried = None;
    crate::creative::click_display(
        &mut carried,
        Some(&potion),
        |_: &ItemStack| 1,
        0,
        Input::Pickup,
    );
    assert_eq!(
        carried.as_ref().and_then(|s| s.potion()),
        Some("minecraft:swiftness")
    );
    // ... and the hotbar slot keeps it: it is not the uncraftable
    // potion, which is a `minecraft:potion` with no contents at all.
    with_bare_menu(Kind::ItemPicker, |env, menu| {
        menu.carried = carried;
        menu.click(env, 45, 0, Input::Pickup).unwrap();
        let in_hand = menu.slot(45).expect("the hotbar slot");
        assert_eq!(in_hand.potion(), Some("minecraft:swiftness"));
        assert_eq!(&*in_hand.item, "minecraft:potion");
    });
}

/// `RecipeCraftingHolder.setRecipeUsed`: when `limited_crafting` is false,
/// crafting works even if the recipe is not known by the player.
#[test]
fn limited_crafting_disabled_allows_crafting_unknown_recipe() {
    let mut recipes = Recipes::empty();
    recipes.crafting.push((
        "oak_planks".into(),
        Recipe::Shapeless {
            ingredients: vec![Ingredient::of(vec!["minecraft:oak_log".into()])],
            result: Template {
                item: Some("minecraft:oak_planks".into()),
                count: 4,
                damage: 0,
                extra: None,
                components: None,
            },
        },
    ));
    let items = Items::for_tests(Default::default());
    let data = MenuData::with_recipes(items, recipes);
    let loop_context = crate::test_resources::loop_context(LoopSide::Client);
    let env = data.env(&loop_context);

    let mut menu = Menu::new(Kind::Inventory);
    menu.set_slot(&env, 1, stack("oak_log", 1));
    assert_eq!(
        menu.slot(0).map(|s| (&*s.item, s.count)),
        Some(("minecraft:oak_planks", 4)),
        "when limited_crafting is false, unlearned recipe should craft"
    );
}

/// `RecipeCraftingHolder.setRecipeUsed`: when `limited_crafting` is true,
/// an unlearned recipe is blocked (result slot is None).
#[test]
fn limited_crafting_enabled_blocks_unknown_recipe() {
    let mut recipes = Recipes::empty();
    recipes.crafting.push((
        "oak_planks".into(),
        Recipe::Shapeless {
            ingredients: vec![Ingredient::of(vec!["minecraft:oak_log".into()])],
            result: Template {
                item: Some("minecraft:oak_planks".into()),
                count: 4,
                damage: 0,
                extra: None,
                components: None,
            },
        },
    ));
    let items = Items::for_tests(Default::default());
    let data = MenuData::with_recipes(items, recipes);
    let known = ["minecraft:stick"];
    let loop_context = crate::test_resources::loop_context(LoopSide::Client);
    let env = Env {
        limited_crafting: true,
        known_recipes: Some(&known),
        ..data.env(&loop_context)
    };

    let mut menu = Menu::new(Kind::Inventory);
    menu.set_slot(&env, 1, stack("oak_log", 1));
    assert_eq!(
        menu.slot(0),
        None,
        "when limited_crafting is true, unknown recipe must produce None in result slot"
    );
}

/// `RecipeCraftingHolder.setRecipeUsed`: when `limited_crafting` is true,
/// a learned recipe (present in `known_recipes`) crafts successfully.
#[test]
fn limited_crafting_enabled_allows_known_recipe() {
    let mut recipes = Recipes::empty();
    recipes.crafting.push((
        "oak_planks".into(),
        Recipe::Shapeless {
            ingredients: vec![Ingredient::of(vec!["minecraft:oak_log".into()])],
            result: Template {
                item: Some("minecraft:oak_planks".into()),
                count: 4,
                damage: 0,
                extra: None,
                components: None,
            },
        },
    ));
    let items = Items::for_tests(Default::default());
    let data = MenuData::with_recipes(items, recipes);
    let known = ["minecraft:oak_planks"];
    let loop_context = crate::test_resources::loop_context(LoopSide::Client);
    let env = Env {
        limited_crafting: true,
        known_recipes: Some(&known),
        ..data.env(&loop_context)
    };

    let mut menu = Menu::new(Kind::Inventory);
    menu.set_slot(&env, 1, stack("oak_log", 1));
    assert_eq!(
        menu.slot(0).map(|s| (&*s.item, s.count)),
        Some(("minecraft:oak_planks", 4)),
        "when limited_crafting is true, learned recipe in known_recipes must craft"
    );
}

/// `RecipeCraftingHolder.setRecipeUsed`: special recipes bypass the `known_recipes` check
/// (`recipe.value().isSpecial()`) and craft even when limited crafting is enabled.
/// A transmuting recipe is a normal crafting recipe (`TransmuteRecipe`
/// extends `NormalCraftingRecipe`, with a book display), so limited
/// crafting gates it like any other recipe until it is known.
#[test]
fn limited_crafting_enabled_allows_special_recipe() {
    use crate::crafting::Special;
    let mut recipes = Recipes::empty();
    recipes.crafting.push((
        "firework_rocket".into(),
        Recipe::Special(Special::FireworkRocket {
            shell: Ingredient::of(vec!["minecraft:paper".into()]),
            fuel: Ingredient::of(vec!["minecraft:gunpowder".into()]),
            star: Ingredient::of(vec!["minecraft:firework_star".into()]),
            result: Template {
                item: Some("minecraft:firework_rocket".into()),
                count: 3,
                damage: 0,
                extra: None,
                components: None,
            },
        }),
    ));
    recipes.crafting.push((
        "dye_shulker_box".into(),
        Recipe::Special(Special::Transmute {
            input: Ingredient::of(vec!["minecraft:shulker_box".into()]),
            material: Ingredient::of(vec!["minecraft:red_dye".into()]),
            min: 1,
            max: 1,
            add_count: false,
            result: Template {
                item: Some("minecraft:red_shulker_box".into()),
                count: 1,
                damage: 0,
                extra: None,
                components: None,
            },
        }),
    ));
    let items = Items::for_tests(Default::default());
    let data = MenuData::with_recipes(items, recipes);
    let known: [&str; 0] = [];
    let loop_context = crate::test_resources::loop_context(LoopSide::Client);
    let env = Env {
        limited_crafting: true,
        known_recipes: Some(&known),
        ..data.env(&loop_context)
    };

    let mut menu = Menu::new(Kind::Inventory);
    menu.set_slot(&env, 1, stack("paper", 1));
    menu.set_slot(&env, 2, stack("gunpowder", 1));
    assert_eq!(
        menu.slot(0).map(|s| (&*s.item, s.count)),
        Some(("minecraft:firework_rocket", 3)),
        "special recipe must craft with limited_crafting: true without being in known_recipes"
    );

    // The transmuting recipe is not special: unknown, it does not craft.
    let mut menu = Menu::new(Kind::Inventory);
    menu.set_slot(&env, 1, stack("shulker_box", 1));
    menu.set_slot(&env, 2, stack("red_dye", 1));
    assert_eq!(
        menu.slot(0).map(|s| (&*s.item, s.count)),
        None,
        "an unknown transmuting recipe must not craft with limited_crafting: true"
    );
}

/// `BrewingStandMenu.PotionSlot.onTake`: a pickup and a shift-click on a
/// bottle slot each queue the taken stack once for the game's hook adapter;
/// with no listener nothing is kept.
#[test]
fn a_bottle_slot_take_records_once_when_a_hook_listens() {
    let root = std::env::temp_dir().join(format!("horizon-brewed-{}", std::process::id()));
    let data = MenuData::temporary(&root);
    let loop_context = crate::test_resources::loop_context(LoopSide::Server);
    let env = &Env {
        player: Some(7),
        player_entity_id: Some(41),
        ..data.env(&loop_context)
    };
    let potion = ItemStack::new("minecraft:potion", 1);
    let mut seen = Vec::new();
    for input in [Input::Pickup, Input::QuickMove] {
        let mut menu = Menu::new(Kind::Brewing);
        menu.set_slot(env, 0, Some(potion.clone()));
        menu.click(env, 0, 0, input).unwrap();
        // Without a listener the take is only the advancement's.
        assert!(menu.brewed_potion_takes.is_empty(), "{input:?}");
        assert_eq!(menu.brewed, std::slice::from_ref(&potion), "{input:?}");

        let mut menu = Menu::new(Kind::Brewing);
        menu.brewed_potion_hook = true;
        menu.set_slot(env, 0, Some(potion.clone()));
        menu.click(env, 0, 0, input).unwrap();
        assert_eq!(
            menu.brewed_potion_takes,
            std::slice::from_ref(&potion),
            "{input:?}"
        );
        for stack in &menu.brewed_potion_takes {
            seen.push(stack.clone());
        }
    }
    assert_eq!(seen, [potion.clone(), potion]);
}
