use super::sources::shared_file;
use super::*;

/// A second load shares an unchanged file, and keeps its own when it differs.
#[test]
fn loads_share_unchanged_recipe_files() {
    let first = shared_file(serde_json::json!({"type": "a"}));
    let same = shared_file(serde_json::json!({"type": "a"}));
    let other = shared_file(serde_json::json!({"type": "b"}));
    assert!(Arc::ptr_eq(&first, &same));
    assert_eq!((&first["type"], &other["type"]), (&"a".into(), &"b".into()));
    let zero = shared_file(serde_json::json!({"seconds": [0.0]}));
    let negative = shared_file(serde_json::json!({"seconds": [-0.0]}));
    assert!(!Arc::ptr_eq(&zero, &negative));
    assert!(Arc::ptr_eq(&zero, &shared_file((*zero).clone())));
    assert!(Arc::ptr_eq(&negative, &shared_file((*negative).clone())));
}

#[test]
fn a_reload_can_return_to_a_still_live_recipe() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("data/minecraft/recipe")).unwrap();
    let context = crate::test_resources::server_load();
    let load = |result: &str| {
        let recipe = serde_json::json!({
            "type": "minecraft:crafting_shapeless",
            "ingredients": ["minecraft:stone"],
            "result": {"id": result},
        });
        let overlay = PackOverlay {
            files: &[(
                "recipe/example:sample".into(),
                vec![recipe.to_string().into_bytes()],
            )],
            ..PackOverlay::NONE
        };
        ResolvedSources::load(root.path(), &overlay, &context).unwrap()
    };
    let window = load("example:original");
    let server = load("example:replacement");
    let reload = load("example:original");
    assert_eq!(
        server.recipes[0].resolved["result"]["id"],
        "example:replacement"
    );
    assert_eq!(
        window.recipes[0].resolved["result"]["id"],
        "example:original"
    );
    assert!(Arc::ptr_eq(
        &window.recipes[0].file,
        &reload.recipes[0].file
    ));
    let released = Arc::downgrade(&server.recipes[0].file);
    drop(server);
    assert!(released.upgrade().is_none());
}
