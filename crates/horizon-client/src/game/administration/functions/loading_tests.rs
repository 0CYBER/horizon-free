use super::*;
use serde_json::json;

#[test]
#[ignore = "daily"]
fn failed_pack_selection_keeps_the_live_library_and_saved_selection() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        let dir = datapack::temp_folder().unwrap();
        let write_pack = |name: &str, predicate: serde_json::Value| {
            let pack = dir.join("datapacks").join(name);
            std::fs::create_dir_all(pack.join("data/prg/predicate")).unwrap();
            let metadata = json!({
                "pack": {
                    "description": "registry admission test",
                    "min_format": [121, 0],
                    "max_format": [121, 0]
                }
            });
            std::fs::write(pack.join("pack.mcmeta"), metadata.to_string()).unwrap();
            std::fs::write(
                pack.join(format!("data/prg/predicate/{name}.json")),
                predicate.to_string(),
            )
            .unwrap();
        };
        write_pack("base", json!({"type":"all_of", "terms":[]}));
        write_pack("extra", json!({"type":"inverted", "term":"prg:missing"}));
        let settings =
            json!({"enabled":["vanilla", "file/base"], "disabled":["file/extra"]}).to_string();
        let settings_path = dir.join("datapacks.json");
        std::fs::write(&settings_path, &settings).unwrap();
        game.world_root = dir.clone();
        game.reload_datapacks(false, &game.level.enabled_features.clone())
            .unwrap();
        game.build_registries();
        game.set_allow_commands(true);
        game.fns.schedule.schedule("prg:later", 100);
        let expected = vec![("prg:later", 100, 1)];
        // The first successful discovery records disabled built-in experiments.
        // A refused activation must retain that exact saved selection.
        let settings = std::fs::read_to_string(&settings_path).unwrap();

        assert!(!game.run_command("datapack enable \"file/extra\""));
        assert_eq!(game.fns.enabled, ["file/base"]);
        assert_eq!(std::fs::read_to_string(&settings_path).unwrap(), settings);
        assert!(game.fns.store.predicates.contains_key("prg:base"));
        assert!(!game.fns.store.predicates.contains_key("prg:extra"));
        assert_eq!(game.fns.schedule.iter().collect::<Vec<_>>(), expected);

        // The references bind now, but a later recipe failure must roll back
        // the very same state as the registry graph failure.
        write_pack("extra", json!({"type":"all_of", "terms":["prg:base"]}));
        let recipe = dir.join("datapacks/extra/data/prg/recipe/bad.json");
        std::fs::create_dir_all(recipe.parent().unwrap()).unwrap();
        std::fs::write(
            &recipe,
            r#"{"type":"stonecutting","ingredient":"stone","result":"prg:missing"}"#,
        )
        .unwrap();
        assert!(!game.run_command("datapack enable \"file/extra\""));
        assert_eq!(game.fns.enabled, ["file/base"]);
        assert_eq!(std::fs::read_to_string(&settings_path).unwrap(), settings);
        assert!(game.fns.store.predicates.contains_key("prg:base"));
        assert!(!game.fns.store.predicates.contains_key("prg:extra"));
        assert_eq!(game.fns.schedule.iter().collect::<Vec<_>>(), expected);

        // Repair the available pack. Enabling now commits both its library and selected id.
        std::fs::remove_file(recipe).unwrap();
        assert!(game.run_command("datapack enable \"file/extra\""));
        assert_eq!(game.fns.enabled, ["file/base", "file/extra"]);
        assert!(game.fns.store.predicates.contains_key("prg:extra"));
        let committed = std::fs::read_to_string(&settings_path).unwrap();
        assert_ne!(committed, settings);

        // Disabling the provider would break the newly admitted dependent pack, so retain both.
        assert!(!game.run_command("datapack disable \"file/base\""));
        assert_eq!(game.fns.enabled, ["file/base", "file/extra"]);
        assert_eq!(std::fs::read_to_string(&settings_path).unwrap(), committed);
        assert!(game.fns.store.predicates.contains_key("prg:base"));
        assert_eq!(game.fns.schedule.iter().collect::<Vec<_>>(), expected);
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// `DataPackCommand.listAvailablePacks` runs `PackRepository.reload` first: a
/// pack copied into the world while it runs becomes available (and
/// `/datapack enable` finds it), and a removed one leaves the list.
#[test]
#[ignore = "daily"]
fn datapack_list_rescans_the_world_folder() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        let dir = datapack::temp_folder().unwrap();
        let write_pack = |name: &str| {
            let pack = dir.join("datapacks").join(name);
            std::fs::create_dir_all(pack.join("data/prl/predicate")).unwrap();
            let metadata = json!({
                "pack": {
                    "description": "list rescan test",
                    "min_format": [121, 0],
                    "max_format": [121, 0]
                }
            });
            std::fs::write(pack.join("pack.mcmeta"), metadata.to_string()).unwrap();
            std::fs::write(
                pack.join(format!("data/prl/predicate/{name}.json")),
                json!({"type":"all_of", "terms":[]}).to_string(),
            )
            .unwrap();
        };
        write_pack("base");
        write_pack("gone");
        std::fs::write(
            dir.join("datapacks.json"),
            json!({"enabled":["vanilla", "file/base", "file/gone"], "disabled":[]}).to_string(),
        )
        .unwrap();
        game.world_root = dir.clone();
        game.reload_datapacks(false, &game.level.enabled_features.clone())
            .unwrap();
        game.build_registries();
        game.set_allow_commands(true);

        write_pack("new");
        std::fs::remove_dir_all(dir.join("datapacks/gone")).unwrap();
        // Before a list the repository is the one loaded, as vanilla's is.
        assert!(!game.run_command("datapack enable \"file/new\""));

        assert!(game.run_command("datapack list"));
        assert_eq!(game.fns.enabled, ["file/base"]);
        assert!(game.fns.packs.iter().any(|pack| pack.id == "file/new"));
        assert!(!game.fns.packs.iter().any(|pack| pack.id == "file/gone"));
        // So do the `enable` and `disable` suggestions.
        let reg = &game.ui.registries;
        assert!(reg.datapacks_disabled.iter().any(|id| id == "file/new"));
        assert!(!reg.datapacks_enabled.iter().any(|id| id == "file/gone"));
        assert!(game.run_command("datapack enable \"file/new\""));
        assert_eq!(game.fns.enabled, ["file/base", "file/new"]);
        assert!(game.fns.store.predicates.contains_key("prl:new"));
        let _ = std::fs::remove_dir_all(&dir);
    });
}
