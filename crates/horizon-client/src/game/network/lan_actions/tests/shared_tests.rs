use super::super::native_entity_refs::tests::with_game;
use super::{copied_respawn_point, reset_use_attack_strength};
use crate::game::api_values::TryIntoApi;
use horizon_client::chunk::Chunk;
use horizon_client::pose::Pose;
use horizon_protocol::packets::play::{ContainerClick, Serverbound};
use mod_api::{BlockPart, InteractionResult as Answer, Registrar};
use std::sync::Arc;
#[test]
fn a_block_break_suppresses_its_positional_duplicate_but_not_an_entity_sound() {
    let mut sound = horizon_client::audio::CapturedSound {
        event: "minecraft:block.stone.break".into(),
        fixed_range: None,
        position: [1.5, 64.5, -2.5],
        volume: 1.0,
        pitch: 1.0,
        source: 4,
        entity: None,
        except_entity: None,
    };
    let broken = [([1.0, 64.0, -3.0], "minecraft:block.stone.break".into())];
    assert!(super::captured_block_break(&sound, &broken));
    let fill = horizon_client::audio::CapturedSound {
        event: "minecraft:item.bucket.fill_powder_snow".into(),
        ..sound.clone()
    };
    assert!(!super::captured_block_break(&fill, &broken));
    sound.entity = Some(37);
    assert!(!super::captured_block_break(&sound, &broken));
    sound.entity = None;
    sound.position[0] += 0.25;
    assert!(!super::captured_block_break(&sound, &broken));
}

#[test]
fn use_swing_resets_attack_charge_only_when_started() {
    let mut ticker = 20;
    reset_use_attack_strength(&mut ticker, 3, 4);
    // A sword's attack speed is 1.6: vanilla's (ticker + 0.5) / 12.5.
    assert_eq!((ticker as f32 + 0.5) / 12.5, 0.04);

    ticker = 8;
    reset_use_attack_strength(&mut ticker, 4, 4);
    assert_eq!(ticker, 8); // No swing, or a swing rejected in its first half.
}

#[test]
#[ignore = "daily"]
fn menu_rules_match_guest_packets_and_prediction() {
    use horizon_client::{
        containers::{BlockEntity, ModBlockEntity, ModBlockEntityFields, ModMenuType},
        items::ItemStack,
        lan::menu::Slots,
        menu::{Input, Kind, Menu},
    };
    use mod_api::{Hooks, MenuPart, MenuSlotRulesEvent, ModEntry, Mods};

    struct Part;
    #[mod_api::horizon_part]
    impl MenuPart for Part {
        fn menu_slot_rules(&self, _: &dyn mod_api::Host, event: &mut MenuSlotRulesEvent<'_>) {
            if mod_api::__private::item_key_id(event.stack.item()).unwrap() == "minecraft:granite"
                && event.stack.count() < 8
            {
                event.may_place = false;
            }
            if event.slot == 0 {
                if mod_api::__private::item_key_id(event.stack.item()).unwrap()
                    == "minecraft:diorite"
                    && event.stack.count() >= 8
                {
                    event.max_stack = 3;
                }
                if matches!(
                    mod_api::__private::item_key_id(event.stack.item()).unwrap(),
                    "minecraft:andesite" | "minecraft:stone"
                ) {
                    event.max_stack = 3;
                }
                if mod_api::__private::item_key_id(event.stack.item()).unwrap() == "minecraft:dirt"
                {
                    event.may_place = false;
                }
            }
        }
    }
    struct Mod;
    #[mod_api::__subscriptions]
    impl Hooks for Mod {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            r.menu_part("minecraft:generic_9x3", Part);
            r.menu_part("test:menu", Part);
        }
    }
    let mods: Mods = vec![ModEntry::new("menu_rules", Box::new(Mod))].into();
    crate::game::api_values::install_parts(&mods).unwrap();
    crate::entry::install_client_hooks();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_guest_turn_tests::with_guests(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let pos = (1, 64, 1);
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(pos.0, pos.1, pos.2, stone).unwrap();
            let menu_type = Box::leak(Box::new(ModMenuType {
                id: "test:menu",
                slots: 27,
                data_slots: 0,
                results: Vec::new(),
                inputs: Vec::new(),
                crafting: None,
                links: None,
                player_equipment: false,
            }));
            for is_mod in [false, true] {
                game.world.block_entities.insert(
                    pos,
                    if is_mod {
                        BlockEntity::Mod(Box::new(ModBlockEntity::new(
                            "test:block".into(),
                            ModBlockEntityFields {
                                items: vec![None; 27],
                                ..Default::default()
                            },
                        )))
                    } else {
                        BlockEntity::Chest(vec![None; 27])
                    },
                );
                let host = game.lan.as_mut().unwrap();
                host.hub.open_container(
                    12,
                    "minecraft:generic_9x3",
                    None,
                    horizon_core::nbt::Tag::String("test".into()),
                    pos,
                    Slots::Block(pos),
                    vec![None; 27],
                    None,
                );
                host.hub.guests.update(0, |guest| {
                    let opened = guest.menu.as_mut().unwrap();
                    if is_mod {
                        opened.registry_id = "test:menu".into();
                        opened.mod_type = Some(menu_type);
                    }
                });
                let window = host.hub.guests[0].menu.as_ref().unwrap().window;
                for (item, existing, expected) in [
                    ("minecraft:dirt", 0, 0),
                    ("minecraft:stone", 0, 3),
                    ("minecraft:diorite", 2, 3),
                ] {
                    let stack = ItemStack::new(item, 8);
                    game.world.block_entities.get_mut(&pos).unwrap().slots_mut()[0] =
                        (existing > 0).then(|| ItemStack::new(item, existing));
                    let mut prediction = Menu::new(if is_mod {
                        Kind::Mod(menu_type)
                    } else {
                        Kind::Chest(3)
                    });
                    prediction.set_registry_id(Some(if is_mod {
                        "test:menu"
                    } else {
                        "minecraft:generic_9x3"
                    }));
                    prediction.load_slot(0, (existing > 0).then(|| ItemStack::new(item, existing)));
                    prediction.carried = Some(stack.clone());
                    prediction
                        .click(&game.menu_env(), 0, 0, Input::Pickup)
                        .unwrap();
                    game.lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| guest.carried = Some(stack));
                    game.lan_guest_packet(
                        12,
                        Serverbound::ContainerClick(ContainerClick {
                            container: window,
                            state: 0,
                            slot: 0,
                            button: 0,
                            input: 0,
                            changed: Vec::new(),
                            carried: None,
                        }),
                    );
                    let actual = game.world.block_entities.get(&pos).unwrap().slots()[0]
                        .as_ref()
                        .map_or(0, |s| s.count);
                    assert_eq!(actual, expected, "{item} mod={is_mod}");
                    assert_eq!(prediction.slot(0).map_or(0, |s| s.count), actual);
                    assert_eq!(
                        actual + prediction.carried.as_ref().map_or(0, |s| s.count),
                        existing + 8
                    );
                    assert_eq!(
                        prediction.carried.as_ref().map_or(0, |s| s.count),
                        game.lan.as_ref().unwrap().hub.guests[0]
                            .carried
                            .as_ref()
                            .map_or(0, |s| s.count)
                    );
                }
                for (item, existing, second, carried, creative, expected) in [
                    ("minecraft:granite", 0, 0, 8, false, (4, 4, 0)),
                    ("minecraft:andesite", 8, 0, 8, false, (3, 4, 9)),
                    ("minecraft:stone", 2, 0, 64, true, (3, 64, 0)),
                    ("minecraft:stone", 2, 63, 64, true, (3, 64, 62)),
                ] {
                    let slots = game.world.block_entities.get_mut(&pos).unwrap().slots_mut();
                    slots[0] = (existing > 0).then(|| ItemStack::new(item, existing));
                    slots[1] = (second > 0).then(|| ItemStack::new(item, second));
                    let mut prediction = Menu::new(if is_mod {
                        Kind::Mod(menu_type)
                    } else {
                        Kind::Chest(3)
                    });
                    prediction.set_registry_id(Some(if is_mod {
                        "test:menu"
                    } else {
                        "minecraft:generic_9x3"
                    }));
                    prediction.load_slot(0, slots[0].clone());
                    prediction.load_slot(1, slots[1].clone());
                    prediction.carried = Some(horizon_client::items::ItemStack::new(item, carried));
                    prediction.creative = creative;
                    game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                        guest.carried = Some(horizon_client::items::ItemStack::new(item, carried));
                        guest.game_mode = if creative {
                            horizon_client::lan::guest::CREATIVE
                        } else {
                            0
                        };
                    });
                    let kind = if creative { 2 << 2 } else { 0 };
                    for (slot, button) in
                        [(-999, kind), (0, kind | 1), (1, kind | 1), (-999, kind | 2)]
                    {
                        prediction
                            .click(&game.menu_env(), slot, button, Input::QuickCraft)
                            .unwrap();
                        game.lan_guest_packet(
                            12,
                            Serverbound::ContainerClick(ContainerClick {
                                container: window,
                                state: 0,
                                slot: slot as i16,
                                button: button as i8,
                                input: 5,
                                changed: Vec::new(),
                                carried: None,
                            }),
                        );
                    }
                    let slots = game.world.block_entities.get(&pos).unwrap().slots();
                    let result = (
                        slots[0].as_ref().map_or(0, |s| s.count),
                        slots[1].as_ref().map_or(0, |s| s.count),
                        game.lan.as_ref().unwrap().hub.guests[0]
                            .carried
                            .as_ref()
                            .map_or(0, |s| s.count),
                    );
                    let predicted = (
                        prediction.slot(0).map_or(0, |s| s.count),
                        prediction.slot(1).map_or(0, |s| s.count),
                        prediction.carried.as_ref().map_or(0, |s| s.count),
                    );
                    assert_eq!(result, expected, "{item} mod={is_mod}");
                    assert_eq!(predicted, expected, "{item} mod={is_mod}");
                    if !creative {
                        assert_eq!(result.0 + result.1 + result.2, existing + carried);
                    }
                }
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update(0, |guest| guest.game_mode = 0);
                game.world.block_entities.get_mut(&pos).unwrap().slots_mut()[0] =
                    Some(horizon_client::items::ItemStack::new("minecraft:dirt", 2));
                let mut prediction = Menu::new(if is_mod {
                    Kind::Mod(menu_type)
                } else {
                    Kind::Chest(3)
                });
                prediction.set_registry_id(Some(if is_mod {
                    "test:menu"
                } else {
                    "minecraft:generic_9x3"
                }));
                prediction.load_slot(
                    0,
                    Some(horizon_client::items::ItemStack::new("minecraft:dirt", 2)),
                );
                prediction.set_player_item(
                    9,
                    Some(horizon_client::items::ItemStack::new("minecraft:dirt", 4)),
                );
                prediction
                    .click(&game.menu_env(), 27, 0, Input::QuickMove)
                    .unwrap();
                game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                    guest.inventory[9] =
                        Some(horizon_client::items::ItemStack::new("minecraft:dirt", 4))
                });
                game.lan_guest_packet(
                    12,
                    Serverbound::ContainerClick(ContainerClick {
                        container: window,
                        state: 0,
                        slot: 27,
                        button: 0,
                        input: 1,
                        changed: Vec::new(),
                        carried: None,
                    }),
                );
                assert_eq!(
                    game.world.block_entities.get(&pos).unwrap().slots()[0]
                        .as_ref()
                        .unwrap()
                        .count,
                    2
                );
                assert_eq!(prediction.slot(0).unwrap().count, 2);
                game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                    guest.inventory.fill(None);
                    guest.inventory[0] =
                        Some(horizon_client::items::ItemStack::new("minecraft:stone", 8));
                });
                game.lan_guest_packet(
                    12,
                    Serverbound::ContainerClick(ContainerClick {
                        container: window,
                        state: 0,
                        slot: 54,
                        button: 0,
                        input: 2,
                        changed: Vec::new(),
                        carried: None,
                    }),
                );
                let guest = &game.lan.as_ref().unwrap().hub.guests[0];
                assert_eq!(guest.inventory[0].as_ref().unwrap().count, 8);
                assert_eq!(guest.inventory.iter().flatten().count(), 1);
                game.world.block_entities.get_mut(&pos).unwrap().slots_mut()[0] =
                    Some(horizon_client::items::ItemStack::new("minecraft:dirt", 2));
                game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                    guest.inventory.fill(None);
                    guest.inventory[0] =
                        Some(horizon_client::items::ItemStack::new("minecraft:stone", 8));
                });
                game.lan_guest_packet(
                    12,
                    Serverbound::ContainerClick(ContainerClick {
                        container: window,
                        state: 0,
                        slot: 0,
                        button: 0,
                        input: 2,
                        changed: Vec::new(),
                        carried: None,
                    }),
                );
                assert_eq!(
                    game.world.block_entities.get(&pos).unwrap().slots()[0]
                        .as_ref()
                        .unwrap()
                        .count,
                    3
                );
                let guest = &game.lan.as_ref().unwrap().hub.guests[0];
                assert_eq!(guest.inventory[0].as_ref().unwrap().count, 5);
                assert_eq!(guest.inventory[1].as_ref().unwrap().count, 2);
                // A component-limited displaced stack fills to 16, then leaves 7 elsewhere.
                let mut limited = ItemStack::new("minecraft:dirt", 8);
                limited.data_mut().set_other(
                    "minecraft:max_stack_size",
                    Some(horizon_core::nbt::Tag::Int(16)),
                );
                game.world.block_entities.get_mut(&pos).unwrap().slots_mut()[0] =
                    Some(limited.clone());
                limited.count = 15;
                game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                    guest.inventory.fill(None);
                    guest.inventory[1] = Some(limited);
                    guest.selected = 1;
                    guest.inventory[0] =
                        Some(horizon_client::items::ItemStack::new("minecraft:stone", 8));
                });
                game.lan_guest_packet(
                    12,
                    Serverbound::ContainerClick(ContainerClick {
                        container: window,
                        state: 0,
                        slot: 0,
                        button: 0,
                        input: 2,
                        changed: Vec::new(),
                        carried: None,
                    }),
                );
                let guest = &game.lan.as_ref().unwrap().hub.guests[0];
                assert_eq!(guest.inventory[1].as_ref().unwrap().count, 16);
                assert_eq!(
                    guest
                        .inventory
                        .iter()
                        .flatten()
                        .filter(|s| &*s.item == "minecraft:dirt")
                        .map(|s| s.count)
                        .sum::<u32>(),
                    23
                );
                game.guest_close_all(12);
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn crafting_guest_self_swap_keeps_eight_items() {
    super::super::native_guest_turn_tests::with_guests(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let table = game
            .pack
            .assets
            .registry
            .default_state("minecraft:crafting_table")
            .unwrap();
        game.world.set(1, 64, 1, table).unwrap();
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.inventory[0] = Some(horizon_client::items::ItemStack::new("minecraft:stone", 8));
        });
        game.lan_open_crafting(12, [1, 64, 1]);
        let window = game
            .lan
            .as_ref()
            .unwrap()
            .menus
            .get(&12)
            .unwrap()
            .crafting
            .table
            .as_ref()
            .unwrap()
            .0;
        game.lan_guest_packet(
            12,
            Serverbound::ContainerClick(ContainerClick {
                container: window,
                state: 0,
                slot: 37,
                button: 0,
                input: 2,
                changed: Vec::new(),
                carried: None,
            }),
        );
        let guest = &game.lan.as_ref().unwrap().hub.guests[0];
        assert_eq!(guest.inventory[0].as_ref().unwrap().count, 8);
        assert_eq!(
            guest
                .inventory
                .iter()
                .flatten()
                .map(|s| s.count)
                .sum::<u32>(),
            8
        );
    });
}

/// `InventoryMenu.removed` and `CraftingMenu.removed` run `super.removed` (the
/// cursor stack back) before `clearContainer` (the grid back), so in an empty
/// inventory the cursor stack takes the first slot and the grid the second.
#[test]
#[ignore = "daily"]
fn closing_a_crafting_grid_puts_the_cursor_stack_back_first() {
    use horizon_client::items::ItemStack;
    use horizon_protocol::packets::play::ContainerClose;
    super::super::native_guest_turn_tests::with_guests(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let table = game
            .pack
            .assets
            .registry
            .default_state("minecraft:crafting_table")
            .unwrap();
        game.world.set(1, 64, 1, table).unwrap();
        let log = ItemStack::new("minecraft:oak_log", 1);
        let cobblestone = ItemStack::new("minecraft:cobblestone", 1);
        let mut placed = Vec::new();
        for table_window in [false, true] {
            game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                guest.inventory.iter_mut().for_each(|slot| *slot = None);
                guest.selected = 0;
            });
            let window = if table_window {
                game.lan_open_crafting(12, [1, 64, 1]);
                let crafting = &mut game
                    .lan
                    .as_mut()
                    .unwrap()
                    .menus
                    .get_mut(&12)
                    .unwrap()
                    .crafting;
                let (window, _, menu, _) = crafting.table.as_mut().unwrap();
                menu.load_slot(1, Some(log.clone()));
                *window
            } else {
                game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                    guest.craft_grid[0] = Some(log.clone());
                });
                0
            };
            game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                guest.carried = Some(cobblestone.clone());
            });
            game.lan_guest_packet(
                12,
                Serverbound::ContainerClose(ContainerClose { container: window }),
            );
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            assert_eq!(guest.carried, None);
            placed.push((guest.inventory[0].clone(), guest.inventory[1].clone()));
        }
        let expected = (Some(cobblestone.clone()), Some(log.clone()));
        assert_eq!(placed, vec![expected.clone(), expected]);
    });
}

/// handleContainerClick acts on the current menu only: behind an open
/// crafting table (a window the hub's `menu` does not hold), a click
/// naming the inventory (window 0) changes nothing; once the table is
/// closed, the same click picks the stack up.
#[test]
#[ignore = "daily"]
fn an_inventory_click_behind_an_open_table_changes_nothing() {
    use horizon_client::items::ItemStack;
    super::super::native_guest_turn_tests::with_guests(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let table = game
            .pack
            .assets
            .registry
            .default_state("minecraft:crafting_table")
            .unwrap();
        game.world.set(1, 64, 1, table).unwrap();
        let stone = ItemStack::new("minecraft:stone", 8);
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.inventory[0] = Some(stone.clone());
        });
        game.lan_open_crafting(12, [1, 64, 1]);
        assert!(game.guest_menu_still_valid(12), "the table is in reach");
        let table_open = |game: &crate::game::Game<'_>| {
            game.lan
                .as_ref()
                .unwrap()
                .menus
                .get(&12)
                .is_some_and(|m| m.crafting.table.is_some())
        };
        assert!(table_open(game));
        // A pickup of the first hotbar slot (inventory menu slot 36).
        let click = |game: &mut crate::game::Game<'_>| {
            game.lan_guest_packet(
                12,
                Serverbound::ContainerClick(ContainerClick {
                    container: 0,
                    state: 0,
                    slot: 36,
                    button: 0,
                    input: 0,
                    changed: Vec::new(),
                    carried: None,
                }),
            );
        };
        click(game);
        let guest = &game.lan.as_ref().unwrap().hub.guests[0];
        assert_eq!(guest.inventory[0], Some(stone.clone()));
        assert_eq!(guest.carried, None);
        assert!(table_open(game), "the table stays open");
        game.guest_close_all(12);
        click(game);
        let guest = &game.lan.as_ref().unwrap().hub.guests[0];
        assert_eq!(guest.inventory[0], None);
        assert_eq!(guest.carried, Some(stone));
    });
}

/// handlePlaceRecipe compares the window id with the current menu: a
/// placement into the 2x2 grid (window 0) sent while a table is open is
/// ignored; once the table is closed, the same placement fills the grid.
#[test]
#[ignore = "daily"]
fn a_place_recipe_behind_an_open_table_moves_nothing() {
    use horizon_client::items::ItemStack;
    use horizon_protocol::packets::recipes::PlaceRecipe;
    super::super::native_guest_turn_tests::with_guests(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let table = game
            .pack
            .assets
            .registry
            .default_state("minecraft:crafting_table")
            .unwrap();
        game.world.set(1, 64, 1, table).unwrap();
        let planks = ItemStack::new("minecraft:oak_planks", 2);
        let index = &world_stations!(game).recipe_index;
        let display = index.first_display("minecraft:stick").unwrap();
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.inventory[0] = Some(planks.clone());
            guest
                .recipe_book
                .add_recipes(index, &["minecraft:stick".to_owned()]);
        });
        game.lan_open_crafting(12, [1, 64, 1]);
        let place = |game: &mut crate::game::Game<'_>| {
            game.lan_guest_packet(
                12,
                Serverbound::PlaceRecipe(PlaceRecipe {
                    container: 0,
                    recipe: display,
                    use_max: false,
                }),
            );
        };
        place(game);
        let guest = &game.lan.as_ref().unwrap().hub.guests[0];
        assert_eq!(guest.inventory[0], Some(planks.clone()));
        assert!(
            guest.craft_grid.iter().all(Option::is_none),
            "the 2x2 grid stays empty behind the table"
        );
        game.guest_close_all(12);
        place(game);
        let guest = &game.lan.as_ref().unwrap().hub.guests[0];
        assert_eq!(
            guest
                .craft_grid
                .iter()
                .flatten()
                .map(|s| s.count)
                .sum::<u32>(),
            2,
            "both planks are in the grid once no window is open"
        );
    });
}

/// A viewer transfer (`horizon:recipe_transfer`) asks `stillValid` first,
/// as the menu packets do: the table's block is gone, so the table closes
/// and the transfer moves nothing out of the inventory. The client is told
/// to close the table first, as `ServerPlayer.tick`'s close tells a vanilla
/// client; the reply that follows names that closed window and says nothing
/// fits (`NotIntoMenu`), so the viewer, whose window is the inventory by
/// then, drops it.
#[test]
#[ignore = "daily"]
fn a_recipe_transfer_into_a_broken_table_moves_nothing() {
    use horizon_client::items::ItemStack;
    use horizon_client::lan::{Out, PlayerSender, recipes};
    use horizon_protocol::packets::play::Clientbound;
    use std::sync::mpsc;
    super::super::native_guest_turn_tests::with_guests(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry;
        let (table, air) = (
            registry.default_state("minecraft:crafting_table").unwrap(),
            registry.default_state("minecraft:air").unwrap(),
        );
        game.world.set(1, 64, 1, table).unwrap();
        let planks = ItemStack::new("minecraft:oak_planks", 2);
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.brand = "horizon".into();
            guest.inventory[0] = Some(planks.clone());
        });
        game.lan_open_crafting(12, [1, 64, 1]);
        assert!(game.guest_menu_still_valid(12), "the table is in reach");
        let window = game.lan.as_ref().unwrap().menus[&12]
            .crafting
            .table
            .as_ref()
            .unwrap()
            .0;
        game.world.set(1, 64, 1, air).unwrap();
        let (tx, rx) = mpsc::channel();
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.sender = PlayerSender::new(tx, Arc::default());
        });
        game.guest_recipe_transfer(12, &{
            let mut w = horizon_protocol::buf::Writer::new();
            w.varint(window);
            w.string("minecraft:stick");
            w.data
        });
        let host = game.lan.as_ref().unwrap();
        assert!(
            host.menus
                .get(&12)
                .is_none_or(|m| m.crafting.table.is_none()),
            "the table closed"
        );
        assert_eq!(host.hub.guests[0].inventory[0], Some(planks));
        let sent: Vec<Clientbound> = rx
            .try_iter()
            .flat_map(|out| match out {
                Out::Packet(body) => vec![body],
                Out::Packets(more) => more,
                Out::Disconnect(_) => panic!("unexpected disconnect"),
            })
            .map(|body| {
                let mut r = horizon_protocol::buf::Reader::new(&body);
                let id = r.varint().unwrap();
                Clientbound::decode(id, r.rest()).unwrap()
            })
            .collect();
        let close = sent
            .iter()
            .position(|p| matches!(p, Clientbound::ContainerClose(c) if c.container == window));
        let reply = sent.iter().position(
            |p| matches!(p, Clientbound::CustomPayload(c) if c.channel == recipes::TRANSFER_CHANNEL),
        );
        let (Some(close), Some(reply)) = (close, reply) else {
            panic!("expected the table's close and the reply, got {sent:?}");
        };
        assert!(close < reply, "the close comes first: {sent:?}");
        let Clientbound::CustomPayload(reply) = &sent[reply] else {
            unreachable!()
        };
        assert_eq!(
            recipes::decode_transfer_reply(&reply.data).unwrap(),
            Some((window, 3)),
            "the closed window, not into this menu"
        );
    });
}

/// A viewer transfer into a table that is still valid fills its grid, as
/// it did before the `stillValid` check: the planks leave the inventory
/// for the table's slots.
#[test]
#[ignore = "daily"]
fn a_recipe_transfer_into_a_valid_table_moves_the_ingredients() {
    use horizon_client::items::ItemStack;
    super::super::native_guest_turn_tests::with_guests(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let table = game
            .pack
            .assets
            .registry
            .default_state("minecraft:crafting_table")
            .unwrap();
        game.world.set(1, 64, 1, table).unwrap();
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.brand = "horizon".into();
            guest.inventory[0] = Some(ItemStack::new("minecraft:oak_planks", 2));
        });
        game.lan_open_crafting(12, [1, 64, 1]);
        assert!(game.guest_menu_still_valid(12), "the table is in reach");
        let window = game.lan.as_ref().unwrap().menus[&12]
            .crafting
            .table
            .as_ref()
            .unwrap()
            .0;
        game.guest_recipe_transfer(12, &{
            let mut w = horizon_protocol::buf::Writer::new();
            w.varint(window);
            w.string("minecraft:stick");
            w.data
        });
        let host = game.lan.as_ref().unwrap();
        assert_eq!(host.hub.guests[0].inventory[0], None, "the planks left");
        let (_, _, menu, _) = host.menus[&12].crafting.table.as_ref().unwrap();
        let in_grid: u32 = (1..10)
            .filter_map(|slot| menu.slot(slot))
            .filter(|stack| &*stack.item == "minecraft:oak_planks")
            .map(|stack| stack.count)
            .sum();
        assert_eq!(in_grid, 2, "both planks are in the table's grid");
    });
}

/// handlePlaceRecipe compares the window id before `stillValid`: a
/// transfer into the 2x2 grid (window 0) sent while a table is open is
/// refused, even when the table is broken and validation closes it.
#[test]
#[ignore = "daily"]
fn a_grid_transfer_behind_a_broken_table_moves_nothing() {
    use horizon_client::items::ItemStack;
    super::super::native_guest_turn_tests::with_guests(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry;
        let (table, air) = (
            registry.default_state("minecraft:crafting_table").unwrap(),
            registry.default_state("minecraft:air").unwrap(),
        );
        game.world.set(1, 64, 1, table).unwrap();
        let planks = ItemStack::new("minecraft:oak_planks", 2);
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.brand = "horizon".into();
            guest.inventory[0] = Some(planks.clone());
        });
        game.lan_open_crafting(12, [1, 64, 1]);
        game.world.set(1, 64, 1, air).unwrap();
        game.guest_recipe_transfer(12, &{
            let mut w = horizon_protocol::buf::Writer::new();
            w.varint(0);
            w.string("minecraft:stick");
            w.data
        });
        assert_eq!(
            game.lan.as_ref().unwrap().hub.guests[0].inventory[0],
            Some(planks)
        );
    });
}

/// Vanilla compares the window id with the current menu before
/// `stillValid`: a window-0 click sent behind a table that validation
/// closes (its block is gone) still changes nothing, even though window 0
/// is the current menu by the time the click would run.
#[test]
#[ignore = "daily"]
fn an_inventory_click_behind_a_broken_table_changes_nothing() {
    use horizon_client::items::ItemStack;
    super::super::native_guest_turn_tests::with_guests(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry;
        let (table, air) = (
            registry.default_state("minecraft:crafting_table").unwrap(),
            registry.default_state("minecraft:air").unwrap(),
        );
        game.world.set(1, 64, 1, table).unwrap();
        let stone = ItemStack::new("minecraft:stone", 8);
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.inventory[0] = Some(stone.clone());
        });
        game.lan_open_crafting(12, [1, 64, 1]);
        assert!(game.guest_menu_still_valid(12), "the table is in reach");
        game.world.set(1, 64, 1, air).unwrap();
        // A pickup of the first hotbar slot (inventory menu slot 36).
        game.lan_guest_packet(
            12,
            Serverbound::ContainerClick(ContainerClick {
                container: 0,
                state: 0,
                slot: 36,
                button: 0,
                input: 0,
                changed: Vec::new(),
                carried: None,
            }),
        );
        let host = game.lan.as_ref().unwrap();
        assert!(
            host.menus
                .get(&12)
                .is_none_or(|m| m.crafting.table.is_none()),
            "validation closed the broken table"
        );
        let guest = &host.hub.guests[0];
        assert_eq!(guest.inventory[0], Some(stone));
        assert_eq!(guest.carried, None);
        assert!(guest.craft_grid.iter().all(Option::is_none));
    });
}

#[test]
#[ignore = "daily"]
fn block_menu_handle_and_use_each_count_the_guest_once() {
    use mod_api::BlockUpdateFlags;
    super::super::native_guest_turn_tests::with_guests(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let chest = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        let pos = (0, 64, 0);
        assert_eq!(
            game.level_set_block(
                level,
                [pos.0, pos.1, pos.2],
                chest,
                BlockUpdateFlags::NEIGHBORS
            ),
            Ok(true)
        );
        // A handle starts here, without an earlier use's `open_menu`.
        assert_eq!(game.open_block_menu(12, pos), super::MenuOpen::Opened);
        assert_eq!(game.block_activity.lid_openers.get(&pos), Some(&1));
        game.guest_close_all(12);
        assert!(!game.block_activity.lid_openers.contains_key(&pos));
        // A block use starts once, when the hand-off installs the menu.
        assert!(
            game.as_guest(12, |game| game
                .open_block_effect_menu([pos.0, pos.1, pos.2]))
                .is_some()
        );
        assert!(game.lan.as_ref().unwrap().hub.guests[0].menu.is_some());
        assert_eq!(game.block_activity.lid_openers.get(&pos), Some(&1));
        game.guest_close_all(12);
        assert!(!game.block_activity.lid_openers.contains_key(&pos));
        {
            let value = 3;
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |guest| guest.game_mode = value);
        }
        assert_eq!(game.open_block_menu(12, pos), super::MenuOpen::Opened);
        assert!(!game.block_activity.lid_openers.contains_key(&pos));
        game.guest_close_all(12);
        assert!(!game.block_activity.lid_openers.contains_key(&pos));
        // The incoming double-count bug kept a shulker open after its last close.
        {
            let value = 0;
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |guest| guest.game_mode = value);
        }
        let shulker = game
            .pack
            .assets
            .registry
            .default_state("minecraft:shulker_box")
            .unwrap();
        let at = [pos.0, pos.1, pos.2];
        assert_eq!(
            game.level_set_block(level, at, shulker, BlockUpdateFlags::NEIGHBORS),
            Ok(true)
        );
        assert!(
            game.as_guest(12, |game| game.open_block_effect_menu(at))
                .is_some()
        );
        assert_eq!(game.be_anims.shulkers[&at].open_count, 1);
        game.guest_close_all(12);
        assert_eq!(game.be_anims.shulkers[&at].open_count, 0);
        assert_eq!(game.open_block_menu(12, pos), super::MenuOpen::Opened);
        assert_eq!(game.be_anims.shulkers[&at].open_count, 1);
        game.guest_close_all(12);
        assert_eq!(game.be_anims.shulkers[&at].open_count, 0);
    });
}

#[test]
#[ignore = "daily"]
fn block_menu_click_keeps_spent_action_on_cancellation() {
    use horizon_client::lan::guest::GuestKind;
    use mod_api::BlockUpdateFlags;
    super::super::native_guest_turn_tests::with_guests(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let chest = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        assert_eq!(
            game.level_set_block(level, [0, 64, 0], chest, BlockUpdateFlags::NEIGHBORS),
            Ok(true)
        );
        assert!(!game.lan_open_container(12, (2, 64, 0)));
        let mut guest = game.lan.as_mut().unwrap().hub.guests.remove(0);
        guest.kind = GuestKind::Fake;
        game.lan.as_mut().unwrap().hub.guests.insert(0, guest);
        assert!(game.lan_open_container(12, (0, 64, 0)));
        assert!(game.lan.as_ref().unwrap().hub.guests[0].menu.is_none());
        let mut guest = game.lan.as_mut().unwrap().hub.guests.remove(0);
        guest.kind = GuestKind::Network;
        game.lan.as_mut().unwrap().hub.guests.insert(0, guest);
        assert!(game.lan_open_container(12, (0, 64, 0)));
        assert!(game.lan.as_ref().unwrap().hub.guests[0].menu.is_some());
    });
}

include!("shared_block_part_tests.rs");
