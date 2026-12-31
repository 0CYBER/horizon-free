#[test]
#[ignore = "daily"]
fn staged_slot_refusal_restores_contents_and_on_take_side_effects() {
    with_menu(Kind::Brewing, |env, menu| {
        let potion = ItemStack::new("minecraft:potion", 1);
        for take in [false, true] {
            for accepted in [false, true] {
                *menu = Menu::new(Kind::Brewing);
                menu.brewed_potion_hook = true;
                if take {
                    menu.set_slot(env, 0, Some(potion.clone()));
                }
                let committed = MenuSlotView { menu, env, slot: 0 }.with_staged(&mut |slot| {
                    if take {
                        assert_eq!(slot.safe_take(1, 1), Some(potion.clone()));
                    } else {
                        assert!(slot.safe_insert(Some(potion.clone()), 1).is_none());
                    }
                    accepted
                });
                assert_eq!(committed, accepted);
                assert_eq!(menu.slot(0), (take != accepted).then_some(&potion));
                assert_eq!(
                    menu.brewed_potion_takes.as_slice(),
                    if take && accepted {
                        std::slice::from_ref(&potion)
                    } else {
                        &[]
                    }
                );
                assert_eq!(
                    menu.brewed.as_slice(),
                    if take && accepted {
                        std::slice::from_ref(&potion)
                    } else {
                        &[]
                    }
                );
            }
        }
    });
}

#[test]
fn mod_result_take_records_the_stack_that_actually_moved() {
    let kind = Kind::Mod(Box::leak(Box::new(crate::containers::ModMenuType {
        id: "test:result_take",
        slots: 2,
        data_slots: 0,
        results: vec![1],
        inputs: vec![],
        links: None,
        crafting: None,
        player_equipment: false,
    })));
    let mut original = ItemStack::new("minecraft:iron_ingot", 7);
    original.data_mut().custom_name = Some(horizon_core::nbt::Tag::String("press output".into()));
    let counted = |count| ItemStack {
        count,
        ..original.clone()
    };

    bare_env(|env| {
        for (input, button, moved) in [
            (Input::Pickup, 0, 7),
            (Input::Pickup, 1, 4),
            (Input::QuickMove, 0, 7),
            (Input::Swap, 0, 7),
        ] {
            let mut menu = Menu::new(kind);
            menu.mod_result_hook = true;
            menu.set_slot(env, 1, Some(original.clone()));
            menu.click(env, 1, button, input).unwrap();
            let left = (moved < 7).then(|| counted(7 - moved));
            assert_eq!(
                menu.take_mod_result_notices(),
                [(1, counted(moved), left)],
                "{input:?} button {button}"
            );
            assert!(menu.take_mod_result_notices().is_empty());
            assert_eq!(
                menu.slot(1).map(|s| s.count),
                (moved < 7).then_some(7 - moved)
            );
        }

        // Only one item fits, even though the result contains seven. A
        // second quick-move attempt (inventory now full) is not a take.
        let mut menu = Menu::new(kind);
        menu.mod_result_hook = true;
        menu.set_slot(env, 1, Some(original.clone()));
        for i in 2..38 {
            menu.set_slot(env, i, stack("stone", 64));
        }
        menu.set_slot(env, 2, Some(counted(63)));
        menu.click(env, 1, 0, Input::QuickMove).unwrap();
        assert_eq!(menu.slot(1), Some(&counted(6)));
        assert_eq!(
            menu.take_mod_result_notices(),
            [(1, counted(1), Some(counted(6)))]
        );
        menu.click(env, 1, 0, Input::QuickMove).unwrap();
        assert!(menu.take_mod_result_notices().is_empty());

        // Multiple real safe takes before a notice drain still describe
        // one slot and the total removed, with its final remainder.
        let mut menu = Menu::new(kind);
        menu.mod_result_hook = true;
        menu.set_slot(env, 1, Some(original.clone()));
        assert_eq!(menu.safe_take(env, 1, 2, u32::MAX), Some(counted(2)));
        assert_eq!(menu.safe_take(env, 1, 1, u32::MAX), Some(counted(1)));
        assert_eq!(
            menu.take_mod_result_notices(),
            [(1, counted(3), Some(counted(4)))]
        );
        assert!(menu.take_mod_result_notices().is_empty());

        // PickupAll may actually take from two declared result slots in
        // one click. Each slot is told once, with its own final remainder.
        let both_results = Kind::Mod(Box::leak(Box::new(crate::containers::ModMenuType {
            id: "test:two_results",
            slots: 2,
            data_slots: 0,
            results: vec![0, 1],
            inputs: vec![],
            links: None,
            crafting: None,
            player_equipment: false,
        })));
        let mut menu = Menu::new(both_results);
        menu.mod_result_hook = true;
        menu.set_slot(env, 0, Some(counted(2)));
        menu.set_slot(env, 1, Some(counted(3)));
        menu.carried = Some(counted(1));
        menu.click(env, 2, 0, Input::PickupAll).unwrap();
        assert_eq!(menu.carried, Some(counted(6)));
        assert_eq!(
            menu.take_mod_result_notices(),
            [(0, counted(2), None), (1, counted(3), None)]
        );

        // Ordinary slots, empty results and menus with no listener are silent.
        let mut menu = Menu::new(kind);
        menu.mod_result_hook = true;
        menu.set_slot(env, 0, Some(original.clone()));
        menu.click(env, 0, 0, Input::QuickMove).unwrap();
        menu.click(env, 1, 0, Input::Pickup).unwrap();
        assert!(menu.take_mod_result_notices().is_empty());
        menu.mod_result_hook = false;
        menu.set_slot(env, 1, Some(original.clone()));
        menu.click(env, 1, 0, Input::Pickup).unwrap();
        assert!(menu.take_mod_result_notices().is_empty());
    });

    // A predicting client must never record an authoritative notification.
    let context = crate::test_resources::loop_context(LoopSide::Client);
    bare_env_in(&context, |env| {
        let mut menu = Menu::new(kind);
        menu.mod_result_hook = true;
        menu.set_slot(env, 1, Some(original.clone()));
        menu.click(env, 1, 0, Input::Pickup).unwrap();
        assert!(menu.take_mod_result_notices().is_empty());
    });
}

#[test]
fn menu_keeps_the_open_window_registry_identity() {
    let mut menu = Menu::new(Kind::Chest(3));
    assert_eq!(menu.registry_id(), None);
    menu.set_registry_id(Some("minecraft:generic_9x3"));
    assert_eq!(menu.registry_id(), Some("minecraft:generic_9x3"));
    menu.set_registry_id(Some("example:chest"));
    assert_eq!(menu.registry_id(), Some("example:chest"));
    menu.set_registry_id(None);
    assert_eq!(menu.registry_id(), None);
}

#[test]
fn inventory_add_respects_component_cap_and_remainder() {
    with_bare_menu(Kind::Inventory, |env, menu| {
        menu.creative = false;
        let mut item = ItemStack::new("minecraft:stone", 15);
        item.data_mut().set_other(
            "minecraft:max_stack_size",
            Some(horizon_core::nbt::Tag::Int(16)),
        );
        menu.set_player_item(0, Some(item.clone()));
        for i in 1..36 {
            menu.set_player_item(i, stack("minecraft:dirt", 64));
        }
        item.count = 8;
        menu.give(env, &mut item);
        assert_eq!(menu.player_item(0).unwrap().count, 16);
        assert_eq!(item.count, 7);
    });
}

#[test]
fn inventory_add_rejects_air_and_empty_stacks() {
    let items = Items::for_tests(Default::default());
    for mut stack in [
        ItemStack::new("minecraft:air", 1),
        ItemStack::new("minecraft:stone", 0),
    ] {
        let mut inventory = [const { None }; 41];
        let count = stack.count;
        assert!(!super::inventory_add(
            &mut inventory,
            0,
            false,
            None,
            &items,
            &mut stack
        ));
        assert!(inventory.iter().all(Option::is_none));
        assert_eq!(stack.count, count);
    }
}

/// `Inventory.add` and `ItemStack.isStackable` read the stack's own
/// components: a stick patched with `minecraft:max_damage` and damaged
/// does not merge, while a damaged pickaxe patched `minecraft:unbreakable`
/// or with `minecraft:max_damage` removed merges again (its item default
/// durability alone would have kept it apart under the old approximation).
#[test]
fn inventory_add_merging_follows_the_stacks_own_durability_components() {
    use horizon_core::nbt::Tag;
    let root = std::env::temp_dir().join(format!("horizon-menu-damaged-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("items.json"),
        r#"{"minecraft:stick":{},"minecraft:diamond_pickaxe":{"minecraft:max_damage":1561}}"#,
    )
    .unwrap();
    let items = Items::catalog(
        &root,
        &horizon_world::loot::PackOverlay::NONE,
        &horizon_world::item_defaults::read(&root).unwrap(),
    )
    .unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let patched = |item: &str, patch: &[(&str, Tag)]| {
        let mut stack = ItemStack::new(item, 5);
        stack.damage = 3;
        for (id, value) in patch {
            stack.data_mut().set_other(id, Some(value.clone()));
        }
        stack
            .data_mut()
            .set_other("minecraft:max_stack_size", Some(Tag::Int(16)));
        stack
    };
    // A damaged, patched-durable stick: not stackable, so the incoming
    // five take their own slot instead of merging into the existing five.
    let durable_stick = patched("minecraft:stick", &[("minecraft:max_damage", Tag::Int(20))]);
    let mut inventory = [const { None }; 41];
    inventory[0] = Some(durable_stick.clone());
    let mut incoming = durable_stick.clone();
    assert!(super::inventory_add(
        &mut inventory,
        0,
        false,
        None,
        &items,
        &mut incoming
    ));
    assert_eq!(incoming.count, 0);
    assert_eq!(inventory[0].as_ref().unwrap().count, 5);
    assert_eq!(inventory[1].as_ref().unwrap().count, 5);
    // Unbreakable, or max_damage removed: not damaged, so they merge.
    for patch in [
        &[("minecraft:unbreakable", Tag::Compound(Default::default()))][..],
        &[("!minecraft:max_damage", Tag::Compound(Default::default()))][..],
    ] {
        let pickaxe = patched("minecraft:diamond_pickaxe", patch);
        let mut inventory = [const { None }; 41];
        inventory[0] = Some(pickaxe.clone());
        let mut incoming = pickaxe;
        assert!(super::inventory_add(
            &mut inventory,
            0,
            false,
            None,
            &items,
            &mut incoming
        ));
        assert_eq!(incoming.count, 0);
        assert_eq!(inventory[0].as_ref().unwrap().count, 10);
        assert!(inventory[1].is_none());
    }
}

#[test]
fn swap_self_does_not_duplicate_and_container_slot_is_distinct() {
    with_bare_menu(Kind::Crafting, |env, menu| {
        menu.set_player_item(0, stack("minecraft:stone", 8));
        menu.click(env, 37, 0, Input::Swap).unwrap();
        assert_eq!(menu.player_item(0).unwrap().count, 8);
        let total: u32 = (0..menu.slot_count())
            .filter_map(|s| menu.slot(s))
            .map(|s| s.count)
            .sum();
        assert_eq!(total, 8);
    });
    with_bare_menu(Kind::Chest(3), |env, menu| {
        menu.set_slot(env, 0, stack("minecraft:dirt", 2));
        menu.set_player_item(0, stack("minecraft:stone", 8));
        menu.click(env, 0, 0, Input::Swap).unwrap();
        assert_eq!(menu.slot(0).unwrap().count, 8);
        assert_eq!(menu.player_item(0).unwrap().count, 2);
    });
}

#[test]
fn quick_move_landing_skips_the_crafter_preview() {
    for kind in [Kind::Crafter, Kind::CrafterBlock] {
        with_bare_menu(kind, |env, menu| {
            menu.load_slot(45, stack("stone", 4));
            assert!(menu.quick_move_landing(env, 45).is_empty());
        });
    }
}

/// `CrafterBlockEntity.fillStackedContents`: a crafter's 3x3 slots are
/// part of the recipe book's craftable contents.
#[test]
fn a_crafters_grid_counts_for_the_recipe_book() {
    with_bare_menu(Kind::CrafterBlock, |env, menu| {
        menu.containers[MAIN][0] = Some(ItemStack::new("minecraft:oak_planks", 4));
        let stacked = menu.stacked_contents(env);
        let planks = crate::crafting::Ingredient::of(vec!["minecraft:oak_planks".to_owned()]);
        assert!(
            stacked.can_craft(&[&planks]),
            "the crafter's own grid stacks"
        );
    });
}

/// `BrewingStandMenu.FuelSlot` and `quickMoveStack` use the same component.
#[test]
fn brewing_fuel_slot_and_quick_move_use_stack_components() {
    let items = Items::for_tests(Default::default());
    let data = MenuData::with_recipes(items, Recipes::empty());
    let loop_context = crate::test_resources::loop_context(LoopSide::Server);
    let env = data.env(&loop_context);
    let mut fuel = ItemStack::new("minecraft:stone", 2);
    fuel.data_mut().set_loot_component(
        "minecraft:brewing_fuel",
        &Some(
            horizon_core::json_nbt::json_to_tag(
                &serde_json::json!({"uses": 7, "speed_multiplier": 2.5}),
            )
            .unwrap(),
        ),
    );
    let mut menu = Menu::new(Kind::Brewing);
    assert!(menu.may_place(&env, 4, &fuel));
    menu.set_slot(&env, 5, Some(fuel));
    assert_eq!(menu.quick_move_landing(&env, 5), vec![4]);
    let ordinary = ItemStack::new("minecraft:stone", 2);
    assert!(!menu.may_place(&env, 4, &ordinary));
    menu.set_slot(&env, 5, Some(ordinary));
    assert!(!menu.quick_move_landing(&env, 5).contains(&4));
}

/// `AbstractFurnaceMenu.isFuel` is `stack.has(COOKING_FUEL)`: a patched-in
/// component admits a non-fuel item to the fuel slot (and quick-move sends
/// it there), a patched-out one refuses a fuel item.
#[test]
fn furnace_fuel_slot_and_quick_move_use_stack_components() {
    let root = std::env::temp_dir().join(format!("horizon-menu-fuel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
    std::fs::write(
        root.join("items.json"),
        r#"{"minecraft:coal": {"minecraft:cooking_fuel": {"burn_time": 1600, "speed_multiplier": 1.0}}, "minecraft:stone": {}}"#,
    )
    .unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap_or_else(|e| {
        panic!(
            "prepared item defaults missing at {}: {e}",
            root.join("items.json").display()
        )
    });
    let items = Items::catalog(&root, &PackOverlay::NONE, &defaults).unwrap();
    let data = MenuData::with_recipes(items, Recipes::empty());
    let loop_context = crate::test_resources::loop_context(LoopSide::Server);
    let env = data.env(&loop_context);
    let mut menu = Menu::new(Kind::Furnace("smelting"));
    menu.creative = false;
    let mut added = ItemStack::new("minecraft:stone", 2);
    added.data_mut().set_loot_component(
        "minecraft:cooking_fuel",
        &Some(
            horizon_core::json_nbt::json_to_tag(
                &serde_json::json!({"burn_time": 20, "speed_multiplier": 1.0}),
            )
            .unwrap(),
        ),
    );
    assert!(menu.may_place(&env, 1, &added));
    menu.set_slot(&env, 30, Some(added));
    assert_eq!(menu.quick_move_landing(&env, 30), vec![1]);
    menu.set_slot(&env, 30, None);

    let mut removed = ItemStack::new("minecraft:coal", 2);
    removed.data_mut().set_other(
        "!minecraft:cooking_fuel",
        Some(horizon_core::nbt::Tag::Compound(Default::default())),
    );
    assert!(!menu.may_place(&env, 1, &removed));
    menu.set_slot(&env, 30, Some(removed));
    assert!(!menu.quick_move_landing(&env, 30).contains(&1));
    menu.set_slot(&env, 30, None);

    assert!(menu.may_place(&env, 1, &ItemStack::new("minecraft:coal", 1)));
    assert!(!menu.may_place(&env, 1, &ItemStack::new("minecraft:stone", 1)));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn refusing_a_merchant_result_leaves_the_next_level_up_its_roll() {
    use crate::merchant::{Session, TradeContext, TradeEnv, Trades, sequence_random};
    use crate::random_sequences::RandomSequences;
    use serde_json::json;
    with_bare_menu(Kind::Merchant, |env, menu| {
        let mut level = RandomSequences::default();
        let id = "minecraft:trade_set/cartographer/level_2";
        let set = "minecraft:cartographer/level_2";
        let trade = json!({"wants":{"id":"minecraft:emerald"},"gives":{"id":"minecraft:glass"}});
        let trades = Trades {
            professions: Arc::new(crate::mobs::villager::ResolvedProfessions::vanilla()),
            trades: [("test:glass".into(), trade.clone())].into(),
            sets: [(
                set.into(),
                json!({"amount":1, "trades":["test:glass"],"random_sequence":id}),
            )]
            .into(),
            tags: Default::default(),
            potion_tags: Default::default(),
        };
        let ctx = TradeContext {
            items: env.items,
            enchantments: env.enchantments,
            variant: "minecraft:plains",
            origin: [0.0; 3],
            maps: None,
        };
        let mut vanilla = sequence_random(1234, id);
        let mut first = trades.offer_from(&ctx, &trade, &mut vanilla).unwrap();
        first.xp = 10;
        let mut session = Session::new(vec![first], true);
        session.profession = "minecraft:cartographer".into();
        session.sequences.insert(id.into(), level.lend(id, 1234));
        menu.merchant = Some(Box::new(session));
        let trade = TradeEnv {
            trades: &trades,
            enchantments: env.enchantments,
            maps: None,
        };
        let env = Env {
            trade: Some(&trade),
            ..*env
        };
        menu.set_slot(&env, 0, stack("emerald", 1));
        for accept in [false, true] {
            let committed = MenuSlotView {
                menu,
                env: &env,
                slot: 2,
            }
            .with_staged(&mut |slot| {
                assert!(slot.safe_take(1, 1).is_some());
                accept
            });
            assert_eq!(committed, accept);
            assert_eq!(
                menu.merchant.as_ref().unwrap().level,
                if accept { 2 } else { 1 }
            );
            assert_eq!(level.take_dirty_nbt().is_some(), accept);
        }
        trades.offers_from_set(&ctx, set, &mut vanilla);
        assert_eq!(level.get(id, 1234).state_words(), vanilla.state_words());
    });
}

/// MerchantResultSlot's removal tally and quick-craft check reset before onTake.
#[test]
fn merchant_takes_record_crafted_counts_once() {
    let items = Items::for_tests(Default::default());
    let data = MenuData::with_recipes(items, Recipes::empty());
    let loop_context = crate::test_resources::loop_context(LoopSide::Server);
    let env = data.env(&loop_context);
    for (input, payment) in [
        (Input::Pickup, 8),
        (Input::QuickMove, 8),
        (Input::Pickup, 3),
    ] {
        let offer = crate::merchant::MerchantOffer {
            base_cost_a: crate::merchant::ItemCost {
                stack: ItemStack::new("minecraft:emerald", 4),
            },
            cost_b: None,
            result: ItemStack::new("minecraft:glass", 3),
            uses: 0,
            max_uses: 100,
            reward_exp: false,
            special_price_diff: 0,
            demand: 0,
            price_multiplier: 0.0,
            xp: 1,
        };
        let mut menu = Menu::new(Kind::Merchant);
        menu.merchant = Some(Box::new(crate::merchant::Session::new(vec![offer], true)));
        menu.set_slot(&env, 0, stack("emerald", payment));
        assert_eq!(menu.slot(2).map(|s| s.count), (payment >= 4).then_some(3));
        assert!(menu.crafted_counts.is_empty(), "a preview is not a take");
        assert_eq!(menu.merchant.as_ref().unwrap().offers[0].uses, 0);
        menu.click(&env, 2, 0, input).unwrap();
        if payment < 4 {
            assert!(menu.crafted_counts.is_empty());
            assert_eq!(menu.slot(0).map(|s| s.count), Some(3));
            assert!(menu.carried.is_none());
            assert_eq!(menu.merchant.as_ref().unwrap().offers[0].uses, 0);
            continue;
        }
        if input == Input::Pickup {
            assert_eq!(menu.carried.as_ref().map(|s| s.count), Some(3));
            menu.click(&env, 31, 0, Input::Pickup).unwrap();
            menu.click(&env, 2, 0, Input::Pickup).unwrap();
        }
        let mut expected = Vec::new();
        for _ in 0..2 {
            expected.push((Arc::<str>::from("minecraft:glass"), 3));
            if input == Input::QuickMove {
                expected.push((Arc::<str>::from("minecraft:air"), 0));
            }
        }
        assert_eq!(menu.crafted_counts, expected);
        assert_eq!(menu.remove_count, 0);
        assert_eq!(menu.merchant.as_ref().unwrap().offers[0].uses, 2);
        assert!(menu.slot(0).is_none());
        assert!(menu.slot(2).is_none());
    }
}

/// A server's merchant on its client: the payment the server sets picks the
/// active offer (`MerchantContainer.setItem`), so a take uses the last trade up
/// at once and adds its xp (`ClientSideMerchant.notifyTrade`, `overrideXp`).
/// The level-up, orb, voice and trade sound stay the server's.
#[test]
fn a_client_merchant_uses_up_a_taken_trade() {
    let items = Items::for_tests(Default::default());
    let data = MenuData::with_recipes(items, Recipes::empty());
    let loop_context = crate::test_resources::loop_context(LoopSide::Client);
    let env = data.env(&loop_context);
    for input in [Input::Pickup, Input::QuickMove] {
        let offer = crate::merchant::MerchantOffer {
            base_cost_a: crate::merchant::ItemCost {
                stack: ItemStack::new("minecraft:emerald", 4),
            },
            cost_b: None,
            result: ItemStack::new("minecraft:glass", 3),
            uses: 11,
            max_uses: 12,
            reward_exp: true,
            special_price_diff: 0,
            demand: 0,
            price_multiplier: 0.0,
            xp: 5,
        };
        let mut session = crate::merchant::Session::new(vec![offer], true);
        session.client_side = true;
        // 8 + 5 reaches level 2's 10 xp on a server's villager.
        session.xp = 8;
        let mut menu = Menu::new(Kind::Merchant);
        menu.merchant = Some(Box::new(session));
        // ClientboundContainerSetSlotPacket for the payment.
        menu.set_slot(&env, 0, stack("emerald", 8));
        assert_eq!(menu.slot(2).map(|s| s.count), Some(3));
        menu.click(&env, 2, 0, input).unwrap();
        assert_eq!(menu.slot(0).map(|s| s.count), Some(4));
        assert!(menu.slot(2).is_none(), "no result once out of stock");
        let m = menu.merchant.as_ref().unwrap();
        assert!(m.offers[0].out_of_stock());
        assert_eq!((m.xp, m.level), (13, 1));
        assert!(m.events.is_empty(), "{input:?}: {:?}", m.events);
    }
}

/// The Mouse Tweaks wheel's targets: vanilla's routing of one item.
#[test]
#[ignore = "daily"]
fn quick_move_landing_routes_a_furnace_like_vanilla() {
    with_menu(Kind::Furnace("smelting"), |env, menu| {
        menu.creative = false;
        // 0 input, 1 fuel, 2 output, 3..30 inventory, 30..39 hotbar.
        let mut landing = |item, count, from| {
            menu.set_slot(env, from, stack(item, count));
            let to = menu.quick_move_landing(env, from);
            menu.set_slot(env, from, None);
            for &t in &to {
                menu.set_slot(env, t, None);
            }
            to
        };
        assert_eq!(landing("raw_iron", 5, 30), [0]);
        assert_eq!(landing("coal", 5, 30), [1]);
        // Neither: between the hotbar and the inventory, as a shift-click.
        assert_eq!(landing("dirt", 5, 30), [3]);
        assert_eq!(landing("dirt", 5, 3), [30]);
        // Out of the fuel slot: moveItemStackTo(3, 39, false).
        assert_eq!(landing("coal", 5, 1), [3]);
    });
}

struct AppleSets;
#[mod_api::__subscriptions]
impl mod_api::Hooks for AppleSets {
    fn recipe_property_sets(
        &self,
        _: &dyn mod_api::DataLoadContext,
        event: &mut mod_api::RecipePropertySetsEvent<'_>,
    ) {
        for set in ["furnace_input", "brewing_reagent", "smithing_addition"] {
            event.additions.push(mod_api::RecipePropertyAddition::new(
                set,
                vec!["minecraft:apple".to_owned()],
            ));
        }
    }
}

/// What a mod adds to the recipe property sets is what the furnace's
/// shift-click, the brewing stand's reagent slot and the smithing
/// table's addition slot take, against the real recipes: with no mod
/// an apple goes to none of them.
#[test]
#[ignore = "daily"]
fn mod_additions_to_the_property_sets_reach_every_reader() {
    let check = |added: bool| {
        with_menu(Kind::Furnace("smelting"), |env, menu| {
            menu.creative = false;
            menu.set_slot(env, 30, stack("apple", 5));
            let to = menu.quick_move_landing(env, 30);
            assert_eq!(to, if added { vec![0] } else { vec![3] });
            let apple = stack("apple", 1).unwrap();
            let root = resource_root();
            let defaults = horizon_world::item_defaults::read(&root).unwrap_or_else(|e| {
                panic!(
                    "prepared item defaults missing at {}: {e}",
                    root.join("items.json").display()
                )
            });
            let stations = crate::stations::StationData::load(
                &root,
                env.items,
                &PackOverlay::NONE,
                &defaults,
                &crate::test_resources::server_load(),
            );
            assert_eq!(stations.brewing.is_reagent(&apple), added);
            assert_eq!(
                env.station_recipes
                    .smithing_accepts(env.loop_context, 2, &apple),
                added
            );
            // Vanilla's own entries stay.
            assert!(
                stations
                    .brewing
                    .is_reagent(&stack("nether_wart", 1).unwrap())
            );
        })
    };
    check(false);
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("apples", Box::new(AppleSets))].into(),
        || check(true),
    );
}

/// `FurnaceResultSlot.checkTakeAchievements` as `ItemSmeltedEvent` sees
/// it: a pickup passes the taken stack and its count; a shift-click with
/// room for 2 of 64 passes the 64 with 2 removed (`onQuickCraft`), then
/// the 62 left with 0 (`onTake`); nothing is kept without a listener.
#[test]
fn a_furnace_take_keeps_what_check_take_achievements_passes() {
    bare_env(|env| {
        let furnace = |hook: bool| {
            let mut menu = Menu::new(Kind::Furnace("smelting"));
            menu.item_smelted_hook = hook;
            menu.set_slot(env, 2, stack("iron_ingot", 64));
            menu
        };

        let mut menu = furnace(true);
        menu.click(env, 2, 0, Input::Pickup).unwrap();
        assert_eq!(menu.item_smelted, [(stack("iron_ingot", 64), 64)]);

        // The inventory full of dirt but for one stack with room for 2.
        let mut menu = furnace(true);
        for s in 3..39 {
            menu.set_slot(env, s, stack("dirt", 64));
        }
        menu.set_slot(env, 3, stack("iron_ingot", 62));
        menu.click(env, 2, 0, Input::QuickMove).unwrap();
        assert_eq!(menu.slot(2), stack("iron_ingot", 62).as_ref());
        assert_eq!(
            menu.item_smelted,
            [(stack("iron_ingot", 64), 2), (stack("iron_ingot", 62), 0),]
        );

        let mut menu = furnace(false);
        menu.click(env, 2, 0, Input::Pickup).unwrap();
        assert!(menu.item_smelted.is_empty());
    });
}

/// `FurnaceResultSlot.checkTakeAchievements` calls `carried.onCraftedBy(player,
/// removeCount)`: a pickup counts the whole stack; a shift-click with room for 2 counts
/// the 2 (`onQuickCraft`), then the 62 left with 0 (`onTake`).
#[test]
fn a_furnace_take_counts_the_item_crafted() {
    bare_env(|env| {
        let mut menu = Menu::new(Kind::Furnace("smelting"));
        menu.set_slot(env, 2, stack("iron_ingot", 64));
        menu.click(env, 2, 0, Input::Pickup).unwrap();
        assert_eq!(
            menu.crafted_counts,
            [(Arc::<str>::from("minecraft:iron_ingot"), 64)]
        );

        let mut menu = Menu::new(Kind::Furnace("smelting"));
        menu.set_slot(env, 2, stack("iron_ingot", 64));
        for s in 3..39 {
            menu.set_slot(env, s, stack("dirt", 64));
        }
        menu.set_slot(env, 3, stack("iron_ingot", 62));
        menu.click(env, 2, 0, Input::QuickMove).unwrap();
        assert_eq!(
            menu.crafted_counts,
            [
                (Arc::<str>::from("minecraft:iron_ingot"), 2),
                (Arc::<str>::from("minecraft:iron_ingot"), 0)
            ]
        );
    });
}
