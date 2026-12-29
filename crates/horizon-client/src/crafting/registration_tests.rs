//! Serializer/type separation and unread-type resolution after conditions.
use super::*;
#[test]
fn serializer_of_no_code_skips_one_file_after_false_conditions() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("data/minecraft/recipe");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("valid.json"), r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:stone"],"result":{"id":"minecraft:stick","count":3}}"#).unwrap();
    std::fs::write(folder.join("known_bad.json"), r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:stone"],"result":{"id":"minecraft:stick","count":100}}"#).unwrap();
    std::fs::write(
        folder.join("unknown.json"),
        r#"{"type":"absent:serializer"}"#,
    )
    .unwrap();
    let items = super::tests::registry(&["stone", "stick"]);
    let load = crate::test_resources::server_load();
    let error = Recipes::load(root.path(), &items, &PackOverlay::NONE, &load)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("known_bad.json")
            && error.contains("count")
            && !error.contains("unknown.json"),
        "{error}"
    );
    std::fs::remove_file(folder.join("known_bad.json")).unwrap();
    // No installed code mod owns `absent`: the file is skipped, the load goes on.
    let recipes = Recipes::load(root.path(), &items, &PackOverlay::NONE, &load).unwrap();
    assert_eq!(recipes.crafting.len(), 1);
    assert_eq!(recipes.by_type.len(), 1);
    assert_eq!(
        recipes.by_type["minecraft:crafting"][0].id,
        "minecraft:valid"
    );
    std::fs::write(
        folder.join("unknown.json"),
        r#"{"type":"absent:serializer","neoforge:conditions":[{"type":"neoforge:not","value":{"type":"neoforge:true"}}]}"#,
    )
    .unwrap();
    let recipes = Recipes::load(root.path(), &items, &PackOverlay::NONE, &load).unwrap();
    assert_eq!(recipes.crafting.len(), 1);
    assert_eq!(
        recipes.by_type["minecraft:crafting"][0].id,
        "minecraft:valid"
    );
    assert_eq!(
        recipes.by_type["minecraft:crafting"][0].json["type"],
        "minecraft:crafting_shapeless"
    );
    std::fs::write(
        folder.join("unknown.json"),
        r#"{"type":"absent:serializer","neoforge:conditions":[{"type":"absent:condition"}]}"#,
    )
    .unwrap();
    let error = Recipes::load(root.path(), &items, &PackOverlay::NONE, &load)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("unknown.json") && error.contains("absent:condition"),
        "{error}"
    );
    assert!(
        !error.contains("unregistered recipe serializer"),
        "conditions must run before serializer lookup: {error}"
    );
}

#[test]
fn recipe_load_reports_all_winning_files_before_publishing() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("data/minecraft/recipe");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("shadowed.json"), b"{").unwrap();
    let files = [
        ("recipe/minecraft:shadowed".into(), vec![br#"{"type":"crafting_shapeless","ingredients":["stone"],"result":"stick","input":"unused:field"}"#.to_vec()]),
        ("recipe/demo:syntax".into(), vec![b"{".to_vec()]),
        ("recipe/demo:serializer".into(), vec![br#"{"type":"minecraft:missing_type"}"#.to_vec()]),
        ("recipe/demo:nested".into(), vec![br#"{"type":"crafting_shapeless","ingredients":[{"type":"neoforge:difference","base":"stone","subtracted":{"type":"neoforge:intersection","children":["stone","demo:missing"]}}],"result":"stick"}"#.to_vec()]),
        ("recipe/demo:result".into(), vec![br#"{"type":"stonecutting","ingredient":"stone","result":"demo:no_output"}"#.to_vec()]),
        ("recipe/demo:transient".into(), vec![br#"{"type":"smelting","ingredient":"stone","result":{"id":"stick","components":{"!map_post_processing":{}}}}"#.to_vec()]),
        ("recipe/demo:disabled".into(), vec![br#"{"type":"crafting_shapeless","ingredients":["demo:missing"],"result":"stick","neoforge:conditions":[{"type":"neoforge:false"}]}"#.to_vec()]),
    ];
    let items = super::tests::registry(&["stone", "stick"]);
    let error = Recipes::load(
        root.path(),
        &items,
        &PackOverlay::new(&files),
        &crate::test_resources::server_load(),
    )
    .err()
    .unwrap()
    .to_string();
    for (name, reason) in [
        ("syntax", "EOF"),
        ("serializer", "minecraft:missing_type"),
        ("nested", "demo:missing"),
        ("result", "demo:no_output"),
        ("transient", "not a persistent component"),
    ] {
        assert!(
            error.lines().any(
                |line| line.contains(&format!("data/demo/recipe/{name}.json"))
                    && line.contains(reason)
            ),
            "{error}"
        );
    }
    assert!(
        !error.contains("disabled") && !error.contains("shadowed"),
        "{error}"
    );
}

struct Silent;
#[mod_api::__subscriptions]
impl mod_api::Hooks for Silent {}

/// A carried content mod's own recipe type is skipped; the same namespace
/// owned by installed code stays fatal.
#[test]
fn carried_content_recipe_type_is_skipped_and_code_owned_is_fatal() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join(horizon_items::content_namespaces::MARKER),
        br#"["oritech"]"#,
    )
    .unwrap();
    let vanilla = root.path().join("data/minecraft/recipe");
    std::fs::create_dir_all(&vanilla).unwrap();
    std::fs::write(vanilla.join("valid.json"), r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:stone"],"result":{"id":"minecraft:stick","count":3}}"#).unwrap();
    let folder = root.path().join("data/oritech/recipe/assembler");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("amethystbud.json"),
        r#"{"type":"oritech:assembler"}"#,
    )
    .unwrap();
    let items = super::tests::registry(&["stone", "stick"]);
    let load = crate::test_resources::server_load();
    let recipes = Recipes::load(root.path(), &items, &PackOverlay::NONE, &load).unwrap();
    assert_eq!(recipes.crafting.len(), 1);
    assert_eq!(recipes.by_type.len(), 1);
    assert_eq!(
        recipes.by_type["minecraft:crafting"][0].id,
        "minecraft:valid"
    );
    assert!(!recipes.by_type.contains_key("oritech:assembler"));
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("oritech", Box::new(Silent))].into(),
        || {
            let error = Recipes::load(root.path(), &items, &PackOverlay::NONE, &load)
                .err()
                .unwrap()
                .to_string();
            assert_eq!(
                error,
                "recipe data/oritech/recipe/assembler/amethystbud.json, unregistered recipe serializer oritech:assembler"
            );
        },
    );
}
struct SpecialGrinding;
impl mod_api::RecipeSerializer for SpecialGrinding {
    type Value = u32;
    fn is_special(&self) -> bool {
        true
    }
    fn codec(&self) -> Option<mod_api::CraftingRecipeCodec<u32>> {
        Some(mod_api::CraftingRecipeCodec::wire())
    }
    fn decode(&self, json: &str) -> std::result::Result<u32, String> {
        let object: Value = serde_json::from_str(json).map_err(|error| error.to_string())?;
        serde_json::from_value(object["duration"].clone()).map_err(|error| error.to_string())
    }
    fn write(&self, duration: &u32) -> std::result::Result<String, String> {
        Ok(format!(r#"{{"duration":{duration}}}"#))
    }
}
struct Machine;
#[mod_api::__subscriptions]
impl mod_api::Hooks for Machine {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.register_recipe_type("machine:grinding");
        r.register_raw_recipe_serializer("machine:grinder_json", "machine:grinding");
        r.register_read_only_recipe_serializer(
            "machine:timed",
            "machine:grinding",
            SpecialGrinding,
        );
        r.register_special_raw_recipe_serializer("machine:hidden", "machine:grinding");
    }
}
#[test]
fn read_only_machine_serializer_reports_separate_type_without_crafting() {
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("machine", Box::new(Machine))].into(),
        || {
            mod_platform::__private::part_tests::install_parts_fixture(&[mod_api::ModEntry::new(
                "machine",
                Box::new(Machine),
            )])
            .unwrap();
            let root = tempfile::tempdir().unwrap();
            let recipes = Recipes::from_sources(
                root.path(),
                &Items::empty(),
                &PackOverlay::NONE,
                vec![(
                    "machine:iron".into(),
                    serde_json::json!({"type":"machine:grinder_json","value":42}),
                )],
                &crate::test_resources::server_load(),
            )
            .unwrap();
            let machine = &recipes.by_type["machine:grinding"];
            assert_eq!(machine.len(), 1);
            assert_eq!(machine[0].kind, "machine:grinding");
            assert_eq!(machine[0].json["type"], "machine:grinder_json");
            assert_eq!(machine[0].json["value"], 42);
            assert!(recipes.crafting.is_empty() && recipes.cooking.is_empty());
            assert!(!recipes.by_type.contains_key("machine:grinder_json"));
            assert!(
                mod_kinds::recipe_type("wrong", "machine:grinding")
                    .unwrap_err()
                    .contains("machine:grinding")
            );
            assert!(
                recipes
                    .find(
                        crate::test_resources::server_loop_context(),
                        &[None, None, None, None],
                        2
                    )
                    .is_none()
            );
        },
    );
}

#[test]
fn special_machine_recipes_survive_loading_without_learning_or_numbering() {
    use crate::recipe_book::{RecipeIndex, Settings};
    let entry = || mod_api::ModEntry::new("machine", Box::new(Machine));
    mod_platform::testing::with_mods(vec![entry()].into(), || {
        mod_platform::__private::part_tests::install_parts_fixture(&[entry()]).unwrap();
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("data/machine/recipe");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(root.path().join("data/minecraft/recipe")).unwrap();
        std::fs::write(
            root.path().join(horizon_items::content_namespaces::MARKER),
            br#"["machine"]"#,
        )
        .unwrap();
        for (file, serializer) in [
            ("a", "grinder_json"),
            ("b", "timed"),
            ("c", "hidden"),
            ("d", "grinder_json"),
        ] {
            std::fs::write(
                dir.join(format!("{file}.json")),
                format!(r#"{{"type":"machine:{serializer}","duration":42}}"#),
            )
            .unwrap();
        }
        let overlay = &PackOverlay::NONE;
        let sources = horizon_items::recipe_sources::sources(root.path(), overlay).unwrap();
        let serialized = sources
            .iter()
            .map(|(id, json)| (id.clone(), json.to_string().into_boxed_str()))
            .collect();
        let recipes = Recipes::load(
            root.path(),
            &Items::empty(),
            overlay,
            &crate::test_resources::server_load(),
        )
        .unwrap();
        assert_eq!(recipes.by_type["machine:grinding"].len(), 4);
        let (_, timed) = recipes
            .mod_read_only
            .iter()
            .find(|(id, _)| id == "machine:b")
            .unwrap();
        assert_eq!(timed.written().unwrap(), r#"{"duration":42}"#);
        for index in [
            RecipeIndex::load(root.path(), overlay),
            RecipeIndex::load_from_sources(&sources),
            RecipeIndex::from_recipes(&recipes),
            RecipeIndex::from_serialized(&serialized),
        ] {
            for id in ["machine:b", "machine:c"] {
                assert!(index.special(id));
                assert_eq!(index.first_display(id), None);
                assert!(index.display_ids(id).is_empty());
            }
            assert_eq!(index.first_display("machine:a"), Some(0));
            assert_eq!(index.first_display("machine:d"), Some(1));
            assert_eq!(index.recipe_of_display(1), Some("machine:d"));
            assert_eq!(index.recipe_of_display(2), None);
            let mut book = Settings::default();
            let ids: Vec<_> = index.ids().cloned().collect();
            let ordinary = vec!["machine:a".to_owned(), "machine:d".to_owned()];
            assert_eq!(book.add_recipes(&index, &ids), (2, ordinary.clone()));
            assert_eq!(book.recipes, ordinary.into_iter().collect());
            assert_eq!(book.to_be_displayed, book.recipes);
            assert_eq!(book.remove_recipes(&index, &ids), [0, 1]);
        }
    });
}

#[test]
fn unknown_serializer_refuses_before_unclaimed_ingredient_is_dropped() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        let file: Value = serde_json::from_str(
            r#"{"type":"minecraft:future_serializer","ingredient":{"type":"absent:ingredient"}}"#,
        )
        .unwrap();
        let sources = vec![("minecraft:future".into(), file)];
        let context = crate::test_resources::server_load();
        let error = ResolvedSources::resolve(sources.clone(), &context)
            .err()
            .unwrap()
            .to_string();
        assert_eq!(
            error,
            "recipe data/minecraft/recipe/future.json, unregistered recipe serializer minecraft:future_serializer"
        );
        let root = tempfile::tempdir().unwrap();
        let error = Recipes::from_sources(
            root.path(),
            &Items::empty(),
            &PackOverlay::NONE,
            sources,
            &context,
        )
        .err()
        .unwrap()
        .to_string();
        assert_eq!(
            error,
            "recipe data/minecraft/recipe/future.json, unregistered recipe serializer minecraft:future_serializer"
        );
    });
}
