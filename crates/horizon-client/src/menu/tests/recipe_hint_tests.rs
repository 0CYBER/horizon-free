//! `CraftingMenu.finishPlacingRecipe`'s `recipeHint`: a recipe-book placement
//! makes the placed recipe's result where an earlier recipe matches the grid
//! too (`RecipeManager.getRecipeFor(type, input, level, recipeHint)`).

use super::*;
use crate::crafting::{Ingredient, Recipe, Template};

/// Two recipes from one log: `a` first (4 planks), then `b` (8 sticks).
fn overlapping() -> Recipes {
    let mut recipes = Recipes::empty();
    for (id, item, count) in [("a", "test:planks", 4), ("b", "test:sticks", 8)] {
        recipes.crafting.push((
            id.into(),
            Recipe::Shapeless {
                ingredients: vec![Ingredient::of(vec!["test:log".into()])],
                result: Template {
                    item: Some(item.into()),
                    count,
                    damage: 0,
                    extra: None,
                    components: None,
                },
            },
        ));
    }
    recipes
}

/// Placing `b` shows `b`'s result and its take awards `b`; a later change to
/// the grid asks with no hint again, so the first match (`a`) is back.
#[test]
fn a_placed_recipe_makes_the_result_over_an_earlier_match() {
    bare_env(|base| {
        let recipes = overlapping();
        let env = Env {
            recipes: &recipes,
            ..*base
        };
        let result = |menu: &Menu| menu.slot(0).map(|s| (s.item.to_string(), s.count));
        for (kind, cell) in [(Kind::Inventory, 1), (Kind::Crafting, 1)] {
            let mut menu = Menu::new(kind);
            menu.set_player_item(0, Some(ItemStack::new("test:log", 3)));
            menu.place_recipe(&env, "minecraft:b", false, false, None);
            assert_eq!(result(&menu), Some(("test:sticks".into(), 8)), "{kind:?}");

            menu.click(&env, 0, 0, Input::Pickup).unwrap();
            let awarded: Vec<_> = menu.crafted.iter().map(|(id, _)| id.as_str()).collect();
            assert_eq!(awarded, ["minecraft:b"], "{kind:?}: awardUsedRecipes");
            assert_eq!(
                menu.carried.as_ref().map(|s| (&*s.item, s.count)),
                Some(("test:sticks", 8))
            );

            menu.carried = None;
            menu.place_recipe(&env, "minecraft:b", false, false, None);
            assert_eq!(result(&menu), Some(("test:sticks".into(), 8)), "{kind:?}");
            menu.set_slot(&env, cell, Some(ItemStack::new("test:log", 2)));
            assert_eq!(
                result(&menu),
                Some(("test:planks".into(), 4)),
                "{kind:?}: a grid change goes back to the first match"
            );
        }
    });
}

#[test]
fn a_rebuilt_mod_grid_keeps_the_placed_recipe_behind_a_replacement() {
    bare_env(|base| {
        let recipes = overlapping();
        let env = Env {
            recipes: &recipes,
            ..*base
        };
        let mut menu = Menu::new(mod_crafting_table());
        menu.set_slot(&env, 1, Some(ItemStack::new("test:log", 1)));
        assert_eq!(menu.slot(0), Some(&ItemStack::new("test:planks", 4)));
        let replacement = Some(ItemStack::new("test:gem", 1));
        menu.restore_prepared_craft(
            Some("b".to_owned()),
            Some(ItemStack::new("test:sticks", 8)),
            replacement.clone(),
        );
        assert_eq!(
            menu.crafting_recipe_result(),
            Some(&ItemStack::new("test:sticks", 8))
        );
        menu.click(&env, 0, 0, Input::Pickup).unwrap();
        assert_eq!(menu.carried, replacement);
        assert_eq!(menu.crafted[0].0, "minecraft:b");
        assert!(menu.slot(1).is_none());
    });
}

fn stackable_logs(env: &Env) -> Items {
    let mut items = env.items.clone();
    for id in ["test:log", "test:planks"] {
        std::sync::Arc::make_mut(&mut items.items).insert(
            id.into(),
            crate::items::ItemInfo {
                max_stack: 64,
                ..Default::default()
            },
        );
    }
    items
}

#[test]
fn shift_crafting_equal_outputs_only_awards_the_placed_recipe_once() {
    bare_env(|base| {
        let mut recipes = overlapping();
        let Recipe::Shapeless { result, .. } = &mut recipes.crafting[1].1 else {
            unreachable!()
        };
        result.item = Some("test:planks".into());
        let items = stackable_logs(base);
        let env = Env {
            items: &items,
            recipes: &recipes,
            ..*base
        };
        for kind in [Kind::Inventory, Kind::Crafting] {
            let mut menu = Menu::new(kind);
            menu.set_player_item(0, Some(ItemStack::new("test:log", 3)));
            menu.place_recipe(&env, "minecraft:b", true, false, None);
            menu.click(&env, 0, 0, Input::QuickMove).unwrap();
            let awards: Vec<_> = menu.crafted.iter().map(|(id, _)| id.as_str()).collect();
            assert_eq!(awards, ["minecraft:b", "minecraft:a", "minecraft:a"]);
            assert_eq!(
                menu.containers[PLAYER]
                    .iter()
                    .flatten()
                    .map(|s| s.count)
                    .sum::<u32>(),
                16
            );
            assert!(menu.crafting_inputs().iter().all(Option::is_none));
        }
    });
}

/// The plain recipe owns the first award, but the earlier cloning recipe
/// decides which inputs remain. Losing the source also stops the repeat.
#[test]
fn shift_crafting_keeps_the_source_of_the_first_match_despite_a_different_award() {
    bare_env(|base| {
        let mut recipes = Recipes::empty();
        let source = Ingredient::of(vec!["minecraft:written_book".into()]);
        let material = Ingredient::of(vec!["minecraft:writable_book".into()]);
        let result = Template {
            item: Some("minecraft:written_book".into()),
            count: 1,
            damage: 0,
            extra: None,
            components: None,
        };
        recipes.crafting.push((
            "clone".into(),
            Recipe::Special(crate::crafting::Special::BookCloning {
                source: source.clone(),
                material: material.clone(),
                min: 0,
                max: 1,
                result: result.clone(),
            }),
        ));
        recipes.crafting.push((
            "plain".into(),
            Recipe::Shapeless {
                ingredients: vec![source, material],
                result,
            },
        ));
        let env = Env {
            recipes: &recipes,
            ..*base
        };
        let mut menu = Menu::new(Kind::Crafting);
        let mut book = ItemStack::new("minecraft:written_book", 1);
        book.data_mut().written = Some(Default::default());
        menu.set_slot(&env, 1, Some(book.clone()));
        menu.set_slot(&env, 2, stack("writable_book", 3));
        menu.restore_recipe_used(Some("plain".into()));

        menu.click(&env, 0, 0, Input::QuickMove).unwrap();
        let awards: Vec<_> = menu.crafted.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            awards,
            ["minecraft:plain", "minecraft:clone", "minecraft:clone"]
        );
        assert_eq!(menu.slot(1), Some(&book));
        assert!(menu.slot(2).is_none());
    });
}
