//! A crafting result a mod leaves in the result slot (`prepare_item_craft`,
//! or a patched `Menu::recompute`) has no recipe behind it: its take still
//! uses up the grid.

use super::*;

/// Paper's `PrepareItemCraftEvent` keeps vanilla's take for a result it sets:
/// one of each occupied slot, with each item's own remainder. A hook's result
/// has no recipe to ask for remainders, so `Menu::on_take` falls back to the
/// items' own; taking it must not leave the grid untouched for another free
/// take.
#[test]
fn a_hook_result_take_uses_up_the_grid_and_its_remainders() {
    struct Tool;
    impl crate::crafting::CraftingRemainder for Tool {
        fn crafting_remainder(&self, stack: &ItemStack) -> Option<ItemStack> {
            (&*stack.item == "test:tool" && stack.damage < 4).then(|| ItemStack {
                count: 1,
                damage: stack.damage + 1,
                ..stack.clone()
            })
        }
    }
    bare_env(|base| {
        let recipes = Recipes::empty();
        let env = Env {
            recipes: &recipes,
            crafting_remainder: Some(&Tool),
            ..*base
        };
        let cases: [(Kind, &[usize]); 3] = [
            (Kind::Inventory, &[1, 4]),
            (Kind::Crafting, &[1, 5, 9]),
            (mod_crafting_table(), &[1, 5, 9]),
        ];
        for (kind, cells) in cases {
            let mut menu = Menu::new(kind);
            menu.set_slot(&env, cells[0], Some(ItemStack::new("minecraft:stick", 2)));
            menu.set_slot(
                &env,
                cells[1],
                Some(ItemStack {
                    damage: 0,
                    ..ItemStack::new("test:tool", 1)
                }),
            );
            if let Some(&cell) = cells.get(2) {
                menu.set_slot(&env, cell, Some(ItemStack::new("minecraft:dirt", 1)));
            }
            // What a hook, or a patched `recompute`, leaves: no recipe matches.
            menu.set_slot(&env, 0, Some(ItemStack::new("minecraft:diamond", 1)));
            menu.click(&env, 0, 0, Input::Pickup).unwrap();
            assert_eq!(menu.carried, Some(ItemStack::new("minecraft:diamond", 1)));
            assert!(menu.slot(0).is_none(), "the result is taken, not left");
            assert_eq!(menu.slot(cells[0]).map(|s| s.count), Some(1));
            assert_eq!(
                menu.slot(cells[1]).map(|s| (s.damage, s.count)),
                Some((1, 1)),
                "the tool's own remainder"
            );
            if let Some(&cell) = cells.get(2) {
                assert!(menu.slot(cell).is_none());
            }
            // A click on the emptied result takes nothing more.
            menu.carried = None;
            menu.click(&env, 0, 0, Input::Pickup).unwrap();
            assert!(menu.carried.is_none());
            assert_eq!(menu.slot(cells[0]).map(|s| s.count), Some(1));
            // The hook answers again for the shorter grid: the next take uses
            // one more of each occupied slot.
            menu.set_slot(&env, 0, Some(ItemStack::new("minecraft:diamond", 1)));
            menu.click(&env, 0, 0, Input::Pickup).unwrap();
            assert!(menu.slot(0).is_none());
            assert!(menu.slot(cells[0]).is_none());
            assert_eq!(
                menu.slot(cells[1]).map(|s| (s.damage, s.count)),
                Some((2, 1))
            );
        }
    });
}

/// The hook path ends in the same `ResultSlot.onTake`: it counts what the
/// take removed once (`checkTakeAchievements`) and resets `removeCount`, so
/// the next take starts from zero instead of counting the first one again.
#[test]
fn a_hook_result_take_counts_the_crafted_amount_once() {
    bare_env(|base| {
        let recipes = Recipes::empty();
        let env = Env {
            recipes: &recipes,
            ..*base
        };
        let mut menu = Menu::new(Kind::Crafting);
        menu.set_slot(&env, 1, Some(ItemStack::new("minecraft:stick", 2)));
        menu.set_slot(&env, 0, Some(ItemStack::new("minecraft:diamond", 1)));
        menu.click(&env, 0, 0, Input::Pickup).unwrap();
        assert_eq!(
            menu.crafted_counts,
            [("minecraft:diamond".into(), 1)],
            "the take counts the one item it removed"
        );
        assert_eq!(menu.remove_count, 0, "checkTakeAchievements reset it");
        // A click on the emptied result takes nothing more, and counts nothing.
        menu.carried = None;
        menu.click(&env, 0, 0, Input::Pickup).unwrap();
        assert_eq!(menu.crafted_counts, [("minecraft:diamond".into(), 1)]);
        assert_eq!(menu.remove_count, 0);
    });
}

#[test]
fn prepared_results_control_take_and_keep_the_original_recipe_check() {
    crate::crafting::mod_kinds::tests::with_recipe(0, |recipes, calls| {
        bare_env(|base| {
            let env = Env {
                recipes: &recipes,
                ..*base
            };
            for kind in [Kind::Inventory, Kind::Crafting, mod_crafting_table()] {
                for action in [Input::Pickup, Input::QuickMove] {
                    let mut menu = Menu::new(kind);
                    let input = ItemStack::new("test:input", 1);
                    menu.set_slot(&env, 1, Some(input.clone()));
                    assert_eq!(menu.slot(0), Some(&ItemStack::new("test:output", 3)));
                    menu.set_prepared_craft(None);
                    menu.click(&env, 0, 0, action).unwrap();
                    assert_eq!(menu.slot(1), Some(&input));
                    assert!(menu.carried.is_none());
                    assert!(menu.containers[PLAYER].iter().all(Option::is_none));
                    assert_eq!(
                        menu.crafting_recipe_result(),
                        Some(&ItemStack::new("test:output", 3))
                    );

                    let replacement = ItemStack::new("test:replacement", 2);
                    menu.set_prepared_craft(Some(replacement.clone()));
                    menu.click(&env, 0, 0, action).unwrap();
                    assert!(menu.slot(1).is_none());
                    assert!(menu.slot(0).is_none());
                    assert_eq!(
                        menu.carried
                            .iter()
                            .chain(menu.containers[PLAYER].iter().flatten())
                            .collect::<Vec<_>>(),
                        [&replacement]
                    );
                    assert_eq!(menu.item_crafted[0].1, replacement);
                }
            }
            calls.lock().unwrap().clear();
            let mut menu = Menu::new(Kind::Inventory);
            menu.set_slot(&env, 1, Some(ItemStack::new("test:input", 2)));
            menu.set_prepared_craft(Some(ItemStack::new("test:output", 1)));
            menu.click(&env, 0, 0, Input::QuickMove).unwrap();
            assert_eq!(
                menu.slot(1).unwrap().count,
                1,
                "the refill needs a fresh answer"
            );
            assert_eq!(calls.lock().unwrap().len(), 1);

            menu.set_prepared_craft(Some(ItemStack::new("test:replacement", 2)));
            menu.containers[GRID][0] = Some(ItemStack::new("test:rest", 1));
            menu.click(&env, 0, 0, Input::Pickup).unwrap();
            assert!(
                menu.carried.is_none(),
                "a stale answer still fails revalidation"
            );
        });
    });
}

#[test]
fn a_listener_must_see_refills_even_when_it_left_the_first_batch_unchanged() {
    crate::crafting::mod_kinds::tests::with_recipe(0, |recipes, _| {
        bare_env(|base| {
            let env = Env {
                recipes: &recipes,
                ..*base
            };
            for (action, button) in [(Input::QuickMove, 0), (Input::Throw, 1)] {
                let mut menu = Menu::new(Kind::Crafting);
                menu.prepare_result_hook = true;
                menu.set_slot(&env, 1, Some(ItemStack::new("test:input", 2)));
                menu.click(&env, 0, button, action).unwrap();
                assert_eq!(menu.slot(1).unwrap().count, 1);
                assert_eq!(menu.item_crafted.len(), 1);
            }
        });
    });
}

#[test]
fn partial_shift_click_drops_smithing_result_remainder() {
    bare_env(|base| {
        let mut menu = Menu::new(Kind::Smithing);
        menu.prepare_result_hook = true;
        menu.item_smithed_hook = true;
        for slot in 4..40 {
            menu.set_slot(base, slot, Some(ItemStack::new("minecraft:dirt", 64)));
        }
        menu.set_slot(base, 4, Some(ItemStack::new("minecraft:emerald", 63)));
        for slot in 0..3 {
            menu.set_slot(base, slot, Some(ItemStack::new("minecraft:stick", 1)));
        }
        menu.set_slot(base, 3, Some(ItemStack::new("minecraft:emerald", 2)));

        menu.click(base, 3, 0, Input::QuickMove).unwrap();

        assert_eq!(menu.slot(4), Some(&ItemStack::new("minecraft:emerald", 64)));
        assert_eq!(menu.dropped, [ItemStack::new("minecraft:emerald", 1)]);
        assert_eq!(menu.item_smithed.len(), 1);
        assert_eq!(
            menu.item_smithed[0].1,
            ItemStack::new("minecraft:emerald", 1)
        );
        for slot in 0..3 {
            assert!(menu.slot(slot).is_none());
        }
    });
}
