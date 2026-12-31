use super::*;

pub(super) fn new(kind: Kind) -> Menu {
    let mut containers: [Vec<Option<ItemStack>>; 4] = Default::default();
    containers[PLAYER] = vec![None; 41];
    let mut slots = Vec::new();
    let mut grid_size = 0;
    let main = |n: usize, role: Role| -> Vec<Slot> {
        (0..n)
            .map(|index| Slot {
                container: MAIN,
                index,
                role,
            })
            .collect()
    };
    let player = |slots: &mut Vec<Slot>| {
        for i in (9..36).chain(0..9) {
            slots.push(Slot {
                container: PLAYER,
                index: i,
                role: Role::Plain,
            });
        }
    };
    let grid = |slots: &mut Vec<Slot>, n: usize| {
        slots.push(Slot {
            container: RESULT,
            index: 0,
            role: Role::CraftResult,
        });
        for index in 0..n * n {
            slots.push(Slot {
                container: GRID,
                index,
                role: Role::Plain,
            });
        }
    };
    let mut data = 0;
    match kind {
        Kind::Inventory => {
            grid_size = 2;
            grid(&mut slots, 2);
            for (i, eq) in [3usize, 2, 1, 0].into_iter().enumerate() {
                slots.push(Slot {
                    container: PLAYER,
                    index: 39 - i,
                    role: Role::Armor(eq),
                });
            }
            player(&mut slots);
            slots.push(Slot {
                container: PLAYER,
                index: OFFHAND,
                role: Role::Plain,
            });
        }
        Kind::Crafting => {
            grid_size = 3;
            grid(&mut slots, 3);
            player(&mut slots);
        }
        Kind::Chest(rows) => {
            containers[MAIN] = vec![None; rows * 9];
            slots.extend(main(rows * 9, Role::Plain));
            player(&mut slots);
        }
        Kind::Hopper => {
            containers[MAIN] = vec![None; 5];
            slots.extend(main(5, Role::Plain));
            player(&mut slots);
        }
        Kind::Dispenser => {
            containers[MAIN] = vec![None; 9];
            slots.extend(main(9, Role::Plain));
            player(&mut slots);
        }
        Kind::Shulker => {
            containers[MAIN] = vec![None; 27];
            slots.extend(main(27, Role::Shulker));
            player(&mut slots);
        }
        Kind::Mod(t) => {
            containers[MAIN] = vec![None; t.slots];
            // A crafting grid is `CraftingMenu`'s: its slots over the
            // grid container, its result over the result container.
            let crafting = t.crafting;
            grid_size = crafting.map_or(0, |c| c.size);
            slots.extend((0..t.slots).map(|index| match crafting {
                Some(c) if c.grid_slots().contains(&index) => Slot {
                    container: GRID,
                    index: index - c.grid,
                    role: Role::Mod,
                },
                Some(c) if c.result == index => Slot {
                    container: RESULT,
                    index: 0,
                    role: Role::CraftResult,
                },
                _ => Slot {
                    container: MAIN,
                    index,
                    role: match t.results.contains(&index) {
                        true => Role::ModResult,
                        false => Role::Mod,
                    },
                },
            }));
            player(&mut slots);
            if t.player_equipment {
                for (i, eq) in [3usize, 2, 1, 0].into_iter().enumerate() {
                    slots.push(Slot {
                        container: PLAYER,
                        index: 39 - i,
                        role: Role::Armor(eq),
                    });
                }
                slots.push(Slot {
                    container: PLAYER,
                    index: OFFHAND,
                    role: Role::Plain,
                });
            }
        }
        Kind::Crafter | Kind::CrafterBlock => {
            containers[MAIN] = vec![None; 9];
            slots.extend(main(9, Role::CrafterIn));
            player(&mut slots);
            slots.push(Slot {
                container: RESULT,
                index: 0,
                role: Role::Inert,
            });
            data = 10;
        }
        Kind::Loom => {
            containers[MAIN] = vec![None; 3];
            for (index, role) in [Role::LoomBanner, Role::LoomDye, Role::LoomPattern]
                .into_iter()
                .enumerate()
            {
                slots.push(Slot {
                    container: MAIN,
                    index,
                    role,
                });
            }
            slots.push(Slot {
                container: RESULT,
                index: 0,
                role: Role::LoomResult,
            });
            player(&mut slots);
            data = 1;
        }
        Kind::Stonecutter => {
            containers[MAIN] = vec![None; 1];
            slots.extend(main(1, Role::Plain));
            slots.push(Slot {
                container: RESULT,
                index: 0,
                role: Role::StoneResult,
            });
            player(&mut slots);
            // selectedRecipeIndex: DataSlot.standalone() starts at 0.
            data = 1;
        }
        Kind::Grindstone => {
            containers[MAIN] = vec![None; 2];
            slots.extend(main(2, Role::GrindInput));
            slots.push(Slot {
                container: RESULT,
                index: 0,
                role: Role::GrindResult,
            });
            player(&mut slots);
        }
        Kind::Anvil => {
            containers[MAIN] = vec![None; 2];
            slots.extend(main(2, Role::Plain));
            slots.push(Slot {
                container: RESULT,
                index: 0,
                role: Role::CombineResult,
            });
            player(&mut slots);
            // cost: DataSlot.standalone() starts at 0.
            data = 1;
        }
        Kind::Smithing => {
            containers[MAIN] = vec![None; 3];
            slots.extend((0..3).map(|index| Slot {
                container: MAIN,
                index,
                role: Role::SmithInput(index),
            }));
            slots.push(Slot {
                container: RESULT,
                index: 0,
                role: Role::CombineResult,
            });
            player(&mut slots);
            // hasRecipeError.
            data = 1;
        }
        Kind::Enchanting => {
            containers[MAIN] = vec![None; 2];
            slots.push(Slot {
                container: MAIN,
                index: 0,
                role: Role::EnchantItem,
            });
            slots.push(Slot {
                container: MAIN,
                index: 1,
                role: Role::Lapis,
            });
            player(&mut slots);
            // costs[3], enchantmentSeed, enchantClue[3], levelClue[3].
            data = 10;
        }
        Kind::Beacon => {
            containers[MAIN] = vec![None; 1];
            slots.extend(main(1, Role::BeaconPay));
            player(&mut slots);
            // levels, primary, secondary.
            data = 3;
        }
        Kind::Cartography => {
            containers[MAIN] = vec![None; 2];
            for (index, role) in [Role::CartoMap, Role::CartoExtra].into_iter().enumerate() {
                slots.push(Slot {
                    container: MAIN,
                    index,
                    role,
                });
            }
            slots.push(Slot {
                container: RESULT,
                index: 0,
                role: Role::CartoResult,
            });
            player(&mut slots);
        }
        Kind::Lectern => {
            containers[MAIN] = vec![None; 1];
            slots.extend(main(1, Role::Plain));
            // The open page (LecternBlockEntity.dataAccess).
            data = 1;
        }
        Kind::Mount(columns) => {
            containers[MAIN] = vec![None; 2 + columns * 3];
            for (index, slot) in ["saddle", "body"].into_iter().enumerate() {
                slots.push(Slot {
                    container: MAIN,
                    index,
                    role: Role::MountEquip(slot),
                });
            }
            slots.extend((2..2 + columns * 3).map(|index| Slot {
                container: MAIN,
                index,
                role: Role::Plain,
            }));
            player(&mut slots);
        }
        Kind::ItemPicker => {
            containers[MAIN] = vec![None; 45];
            slots.extend(main(45, Role::CreativeDisplay));
            // addInventoryHotbarSlots.
            slots.extend((0..9).map(|index| Slot {
                container: PLAYER,
                index,
                role: Role::Plain,
            }));
        }
        Kind::Merchant => {
            containers[MAIN] = vec![None; 2];
            slots.extend(main(2, Role::Plain));
            slots.push(Slot {
                container: RESULT,
                index: 0,
                role: Role::MerchantResult,
            });
            player(&mut slots);
        }
        Kind::Brewing => {
            containers[MAIN] = vec![None; 5];
            for (index, role) in [
                Role::Potion,
                Role::Potion,
                Role::Potion,
                Role::Ingredient,
                Role::BrewFuel,
            ]
            .into_iter()
            .enumerate()
            {
                slots.push(Slot {
                    container: MAIN,
                    index,
                    role,
                });
            }
            player(&mut slots);
            data = 4;
        }
        Kind::Furnace(_) => {
            containers[MAIN] = vec![None; 3];
            slots.extend([
                Slot {
                    container: MAIN,
                    index: 0,
                    role: Role::Plain,
                },
                Slot {
                    container: MAIN,
                    index: 1,
                    role: Role::Fuel,
                },
                Slot {
                    container: MAIN,
                    index: 2,
                    role: Role::Output,
                },
            ]);
            player(&mut slots);
            data = 4;
        }
    }
    containers[GRID] = vec![None; grid_size * grid_size];
    containers[RESULT] = vec![None; 1];
    Menu {
        stamp: storage::MutationStamp::fresh(),
        state: storage::State {
            kind,
            registry_id: match kind {
                Kind::Mod(kind) => Some(kind.id.into()),
                _ => None,
            },
            block_pos: None,
            slot_snapshot: SlotSnapshot::default(),
            slots,
            containers,
            grid_size,
            recipe_hint: None,
            recipe_used: None,
            prepared_craft: None,
            container_limits: Vec::new(),
            carried: None,
            data: vec![0; data],
            creative: false,
            selected: 0,
            drops: Vec::new(),
            dropped: Vec::new(),
            throws_left: None,
            quick_status: 0,
            quick_type: 0,
            quick_slots: Vec::new(),
            loom_patterns: Vec::new(),
            sounds: Vec::new(),
            player_sounds: Vec::new(),
            crafted: Vec::new(),
            item_crafted: Vec::new(),
            crafted_counts: Vec::new(),
            handout_entries: 0,
            remove_count: 0,
            brewed: Vec::new(),
            brewed_potion_hook: false,
            brewed_potion_takes: Vec::new(),
            mod_result_hook: false,
            mod_result_takes: Vec::new(),
            item_smelted_hook: false,
            item_smelted: Vec::new(),
            item_smithed_hook: false,
            prepare_result_hook: false,
            item_smithed: Vec::new(),
            output_removed: 0,
            equipped: Vec::new(),
            merchant: None,
            stone: Stonecutter::default(),
            ground: None,
            levels: 0,
            level_change: 0,
            anvil: Anvil::default(),
            combined: false,
            anvil_hook: false,
            anvil_craft: None,
            grind_hook: false,
            grind_take: None,
            grind_xp: -1,
            anvil_made: false,
            enchant_changed: false,
            enchant_button: None,
            may_build: true,
            mount: None,
            sources: Vec::new(),
        },
    }
    .with_initial_data()
}
