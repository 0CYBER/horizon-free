use super::*;
#[test]
fn crafting_remainder_book_copy_preserves_generation_and_components() {
    let mut recipes = Recipes::empty();
    recipes.crafting.push((
        "copy".into(),
        Recipe::Special(Special::BookCloning {
            source: Ingredient::of(vec!["minecraft:written_book".into()]),
            material: Ingredient::of(vec!["minecraft:writable_book".into()]),
            min: 1,
            max: 2,
            result: Template {
                item: Some("minecraft:written_book".into()),
                count: 1,
                damage: 0,
                extra: None,
                components: None,
            },
        }),
    ));
    let mut book = ItemStack::new("minecraft:written_book", 1);
    book.data_mut().written = Some(crate::item_data::WrittenBook {
        title: "Original".into(),
        author: "Author".into(),
        generation: 1,
        pages: vec!["page".into()],
        ..Default::default()
    });
    let grid = [
        Some(book.clone()),
        Some(ItemStack::new("minecraft:writable_book", 1)),
        None,
        None,
    ];
    let calls = std::cell::Cell::new(0);
    let ctx = crate::test_resources::server_loop_context();
    let remainder = recipes.remainders(ctx, "copy", &grid, 2, &|_| {
        calls.set(calls.get() + 1);
        None
    });
    assert_eq!(calls.get(), 1, "source book copy ends search");
    assert_eq!(remainder, vec![Some(book), None, None, None]);
    let written = remainder[0]
        .as_ref()
        .unwrap()
        .data()
        .unwrap()
        .written
        .as_ref()
        .unwrap();
    assert_eq!(written.generation, 1);
    assert_eq!(written.pages, ["page"]);
}

#[test]
fn multiple_invalid_recipe_types_are_reported_together() {
    let context = horizon_world::native_load_context::LoadContext::new(
        horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
        Arc::new(horizon_world::native_load_context::LoadInputs::new(
            Default::default(),
            Default::default(),
        )),
        [],
    );
    let sources = vec![
        (
            "alpha:bad_one".to_owned(),
            serde_json::json!({"type": "minecraft:unknown_one"}),
        ),
        (
            "alpha:good".to_owned(),
            serde_json::json!({"type": "minecraft:crafting_shapeless"}),
        ),
        (
            "beta:bad_two".to_owned(),
            serde_json::json!({"type": "minecraft:unknown_two"}),
        ),
    ];
    let err = ResolvedSources::resolve(sources, &context)
        .err()
        .expect("expected combined recipe error")
        .to_string();
    assert!(err.contains("alpha/recipe/bad_one.json"), "{err}");
    assert!(err.contains("minecraft:unknown_one"), "{err}");
    assert!(err.contains("beta/recipe/bad_two.json"), "{err}");
    assert!(err.contains("minecraft:unknown_two"), "{err}");

    let resolved = ResolvedSources {
        recipes: vec![
            ResolvedRecipe {
                name: "alpha:bad_one".into(),
                file: Arc::new(serde_json::json!({"type": "minecraft:unknown_one"})),
                resolved: Arc::new(serde_json::json!({"type": "minecraft:unknown_one"})),
            },
            ResolvedRecipe {
                name: "beta:bad_two".into(),
                file: Arc::new(serde_json::json!({"type": "minecraft:unknown_two"})),
                resolved: Arc::new(serde_json::json!({"type": "minecraft:unknown_two"})),
            },
        ],
        ..ResolvedSources::default()
    };
    let items = Items::for_tests(HashMap::new());
    let err = Recipes::from_resolved(&std::env::temp_dir(), &items, &PackOverlay::NONE, &resolved)
        .err()
        .expect("expected combined recipe error")
        .to_string();
    assert!(err.contains("alpha/recipe/bad_one.json"), "{err}");
    assert!(err.contains("beta/recipe/bad_two.json"), "{err}");
}
