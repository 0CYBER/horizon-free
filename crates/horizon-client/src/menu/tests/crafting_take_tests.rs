//! `ResultSlot.remove` counts what was asked for, not the whole stack the
//! result container hands over.
use super::{bare_env, stack, with_bare_menu, with_menu};
use crate::crafting::{Ingredient, Recipe, Recipes, Special, Template};
use crate::menu::{Env, Input, Kind, Maps, Menu};
use std::cell::Cell;

/// A right click asks for half the result, and `ResultContainer.removeItem`
/// still hands over all of it: vanilla awards `min(amount, count)` = 2 for
/// four planks, not 4.
#[test]
#[ignore = "daily"]
fn a_secondary_click_counts_only_the_amount_it_asked_for() {
    with_menu(Kind::Crafting, |env, menu| {
        menu.creative = false;
        menu.set_slot(env, 1, stack("oak_log", 1));
        assert_eq!(menu.slot(0).map(|s| s.count), Some(4));
        menu.click(env, 0, 1, Input::Pickup).unwrap();
        // The whole result stack goes to the cursor.
        assert_eq!(menu.carried.as_ref().map(|s| s.count), Some(4));
        let counted: Vec<_> = menu
            .crafted_counts
            .iter()
            .map(|(item, count)| (item.to_string(), *count))
            .collect();
        assert_eq!(counted, [("minecraft:oak_planks".to_owned(), 2)]);
    });
}

#[test]
#[ignore = "daily"]
fn a_number_key_take_counts_the_whole_result() {
    with_menu(Kind::Crafting, |env, menu| {
        menu.creative = false;
        menu.set_slot(env, 1, stack("oak_log", 1));
        menu.click(env, 0, 0, Input::Swap).unwrap();
        assert_eq!(menu.player_item(0).map(|s| s.count), Some(4));
        assert_eq!(menu.crafted_counts, [("minecraft:oak_planks".into(), 4)]);
    });
}

struct TestMaps(Cell<i32>);
impl Maps for TestMaps {
    fn with_staged(&self, edit: &mut dyn FnMut(&dyn Maps) -> bool) -> bool {
        let last = self.0.get();
        let accepted = edit(self);
        if !accepted {
            self.0.set(last);
        }
        accepted
    }

    fn state(&self, id: i32) -> Option<(bool, u8)> {
        (id == 0).then_some((false, 0))
    }

    fn derive(&self, id: i32, _scale: bool) -> Option<i32> {
        self.state(id)?;
        self.0.set(self.0.get() + 1);
        Some(self.0.get())
    }
}

/// Landing prediction must find the transferred map, even though ResultSlot
/// processes a second copy, and leave both IDs available for the real click.
#[test]
fn crafting_map_landing_does_not_spend_either_map_id() {
    with_bare_menu(Kind::Crafting, |env, menu| {
        let maps = TestMaps(Cell::new(0));
        let env = Env {
            maps: Some(&maps),
            ..*env
        };
        let mut result = stack("filled_map", 1).unwrap();
        result.data_mut().map_id = Some(0);
        result.data_mut().map_post_processing = Some(1);
        menu.set_slot(&env, 0, Some(result));
        assert_eq!(menu.clone().quick_move_landing(&env, 0), [45]);
        assert_eq!(maps.0.get(), 0);

        menu.click(&env, 0, 0, Input::QuickMove).unwrap();
        let moved = menu.slot(45).unwrap().data().unwrap();
        assert_eq!(moved.map_id, Some(1));
        assert_eq!(moved.map_post_processing, None);
        assert_eq!(maps.0.get(), 2);
    });
}

#[test]
fn cartography_keeps_the_same_processed_result_until_taken() {
    with_bare_menu(Kind::Cartography, |env, menu| {
        let maps = TestMaps(Cell::new(0));
        let env = Env {
            maps: Some(&maps),
            ..*env
        };
        let mut source = stack("filled_map", 1).unwrap();
        source.data_mut().map_id = Some(0);
        menu.set_slot(&env, 0, Some(source));
        menu.set_slot(&env, 1, stack("glass_pane", 1));
        for i in 0..36 {
            menu.set_player_item(i, stack("stone", 64));
        }
        menu.click(&env, 2, 0, Input::QuickMove).unwrap();
        let result = menu.slot(2).unwrap().clone();
        assert_eq!(result.data().unwrap().map_id, Some(1));
        assert_eq!(result.data().unwrap().map_post_processing, None);

        menu.set_player_item(8, None);
        menu.click(&env, 2, 0, Input::QuickMove).unwrap();
        assert_eq!(menu.player_item(8), Some(&result));
        assert_eq!(maps.0.get(), 1);
    });
}

#[test]
fn a_blocked_extension_keeps_its_map_and_validates_against_the_recipe_on_retry() {
    crate::crafting::mod_kinds::tests::with_recipe(0, |mut recipes, _| {
        recipes.crafting.push((
            "map_extending".into(),
            Recipe::Special(Special::MapExtending {
                map: Ingredient::of(vec!["minecraft:filled_map".into()]),
                material: Ingredient::of(vec!["minecraft:paper".into()]),
                result: Template::parse(&serde_json::json!({"id":"minecraft:filled_map"})).unwrap(),
            }),
        ));
        with_bare_menu(Kind::Crafting, |env, menu| {
            let maps = TestMaps(Cell::new(0));
            let env = Env {
                maps: Some(&maps),
                recipes: &recipes,
                ..*env
            };
            for i in 1..=9 {
                menu.set_slot(&env, i, stack("paper", 1));
            }
            let mut source = stack("filled_map", 1).unwrap();
            source.data_mut().map_id = Some(0);
            menu.set_slot(&env, 5, Some(source));
            let preview = menu.slot(0).unwrap().clone();
            for i in 0..36 {
                menu.set_player_item(i, stack("stone", 64));
            }
            menu.click(&env, 0, 0, Input::QuickMove).unwrap();
            assert!(menu.item_crafted.is_empty());
            assert_eq!(menu.crafting_recipe_result(), Some(&preview));
            let processed = menu.slot(0).unwrap().clone();
            assert_eq!(processed.data().unwrap().map_id, Some(1));

            // A guest's server prepares again after each click on the same grid.
            menu.set_prepared_craft(Some(preview));
            menu.set_player_item(8, None);
            menu.click(&env, 0, 0, Input::QuickMove).unwrap();
            assert_eq!(menu.player_item(8), Some(&processed));
            assert_eq!(menu.item_crafted[0].1, processed);
            assert!(menu.crafting_inputs().iter().all(Option::is_none));
            assert_eq!(maps.0.get(), 1);
        });
    });
}

#[test]
fn crafted_notices_match_the_map_and_quantity_delivered_by_each_take() {
    bare_env(|env| {
        for kind in [Kind::Crafting, Kind::Inventory] {
            for action in [Input::QuickMove, Input::Pickup, Input::Swap, Input::Throw] {
                let maps = TestMaps(Cell::new(0));
                let mut recipes = Recipes::empty();
                // Both grids can serve this custom result. Only two fit in a slot.
                recipes.crafting.push((
                    "test:maps".into(),
                    Recipe::Shapeless {
                        ingredients: vec![Ingredient::of(vec!["minecraft:paper".into()])],
                        result: Template::parse(&serde_json::json!({
                            "id": "minecraft:filled_map", "count": 3,
                            "components": {
                                "minecraft:map_id": 0, "minecraft:map_post_processing": "scale",
                                "minecraft:max_stack_size": 2
                            }
                        }))
                        .unwrap(),
                    },
                ));
                let env = Env {
                    maps: Some(&maps),
                    recipes: &recipes,
                    ..*env
                };
                let mut menu = Menu::new(kind);
                menu.set_slot(&env, 1, stack("paper", 1));
                menu.click(&env, 0, 0, action).unwrap();
                let delivered = match action {
                    Input::QuickMove => menu.player_item(8),
                    Input::Pickup => menu.carried.as_ref(),
                    Input::Swap => menu.player_item(0),
                    Input::Throw => menu.dropped.first(),
                    _ => unreachable!(),
                }
                .unwrap();
                assert_eq!(delivered.data().unwrap().map_id, Some(1));
                assert_eq!(
                    delivered.count,
                    if action == Input::QuickMove { 2 } else { 3 }
                );
                assert_eq!(menu.item_crafted.len(), 1);
                assert_eq!(&menu.item_crafted[0].1, delivered);
                let double = kind == Kind::Crafting && action == Input::QuickMove;
                assert_eq!(maps.0.get(), if double { 2 } else { 1 });
            }
        }
    });
}
